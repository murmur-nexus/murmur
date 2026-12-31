# How to run a capsule on your subscription

A capsule normally reaches a model over HTTPS with an API key you declare in its manifest. Under `transport: process` it instead drives a harness CLI you are already logged into — `claude` for a Claude subscription, `codex` for a ChatGPT subscription — so the work is billed to that login rather than to a key. Murmur still owns the task, the tools, the trace and the A2A door; the harness owns the model calls and the conversation.

??? definition "What is a process driver?"
    A **process driver** is a WASM artifact declared with `runtime: driver` that knows how to drive one harness CLI: which executable to run, which arguments to pass, how to read its output, and what its exit codes mean. Murmur's runtime holds none of that — it resolves a binary, moves bytes, and records what the driver says happened.

    A process driver is granted nothing: no environment, no files, no network, and no Murmur host interface. `murmur/driver-claude-code` drives the Claude CLI and `murmur/driver-codex-cli` drives the Codex CLI.

The relevant manifest options are:

| Option | Controls |
|---|---|
| [inference.transport](../reference/manifest.md#field-inference) | Whether the capsule calls a provider API or drives a harness subprocess |
| [inference.driver.artifact](../reference/manifest.md#field-inference) | The process driver artifact that knows this harness |
| [inference.command](../reference/manifest.md#field-inference) | The executable to run instead of the one the driver names |
| [inference.max_turns](../reference/manifest.md#field-inference) | How many model steps one task may take |
| [inference.system_prompt_file](../reference/manifest.md#inference-system-prompt) | The instructions the agent runs under |
| [capabilities.env.allow](../reference/manifest.md#field-capabilities) | Every environment variable the harness process may see |
| [capabilities.harness.paths](../reference/manifest.md#capabilities-harness) | The host folders the harness may read and write, such as its login folder |
| [capabilities.network.allow](../reference/manifest.md#field-capabilities) | The hosts the harness may reach |
| [lifecycle.conversation](../reference/manifest.md#lifecycle-conversation) | Whether tasks in one context continue the same harness session |

---

## What this transport costs you

Read this before you choose it. Four things are true here that are not true of `transport: http`.

| Cost | What it means |
|---|---|
| The harness runs under the capsule's class | The harness process runs under the same containment as a shell command: on `scoped` it is in the session's network and PID namespaces behind the egress proxy, under seccomp, Landlock, the session cgroup and rlimits; on `sealed` it also runs inside the composed root. What it needs beyond that — its install folder, its config and login folder, its inference host — the process driver declares and the manifest grants through [`capabilities.harness`](../reference/manifest.md#capabilities-harness) and `capabilities.network.allow`. See [The process harness](../reference/containment.md#process-harness). |
| The capsule depends on your machine | It runs on your login and on whichever `claude` or `codex` version is installed. The manifest pins neither, so the same manifest on two machines is not the same capsule. |
| Murmur counts what it is told | The harness reaches its provider with its own credentials, so no request passes through Murmur. The token counts in the trace are the harness's own report of what it spent, relayed by the driver — not requests Murmur measured. [inference.max_session_tokens](../reference/manifest.md#inference-max-session-tokens) and `spend.machine_tokens_per_day` are enforced against those reported numbers. |
| The harness's own configuration does not load | The driver launches the harness so that it reads none of its own configuration on this machine — `claude` with `--setting-sources ""`, keeping out its `CLAUDE.md`, settings and hook scripts; `codex` with `--ignore-user-config`, keeping out its config and project `AGENTS.md`. The agent's instructions come from the manifest, which can name files in the work folder, such as the repository's `AGENTS.md` or `CLAUDE.md`, through [inference.instruction_files](../reference/manifest.md#inference-instruction-files). The capsule's own `runtime: hook` artifacts run exactly as they do on `transport: http`. |

These are the harness's own numbers, not Murmur's. On [`transport: http`](../reference/manifest.md#transport-http) Murmur builds every request and counts it before sending; here it counts what the harness said it spent, and a harness that reports nothing leaves the count absent rather than zero. A manifest that sets either ceiling against a driver that reports no usage is refused at launch with `E-RUN-038`, so a ceiling never stands over a run nothing could measure.

---

## Step 1 — log in to the harness CLI

The capsule authenticates as you. Install the CLI for your subscription and log in once:

=== "Claude Code"

    ```bash
    claude login
    claude --version
    ```

    The capsule reads the login out of `~/.claude` under the `HOME` it is given, which is why
    `HOME` is one of the variables the driver requires.

    A run whose harness session reports an API key prints
    [`warning[W-SEC-031]`](../reference/diagnostics.md#w-sec-031) and keeps going: the harness
    still reports what it spent and both ceilings still count it, but the bill arrives against that
    key rather than the subscription. On a subscription login the warning does not appear.

=== "Codex CLI"

    ```bash
    codex login
    codex --version
    ```

    The capsule reads the login out of `~/.codex` under the `HOME` it is given, which is why
    `HOME` is one of the variables the driver requires. A Codex moved elsewhere with `CODEX_HOME`
    keeps its login where the harness cannot reach it.

    Log in with your ChatGPT account. A login made with `codex login --with-api-key` is stored in
    the same place, and every turn then bills that key; Codex does not say which kind of login a
    turn used, so Murmur cannot warn you.

The version `--version` prints is the version your capsule runs on — the manifest pins neither it
nor your login. An API key cannot reach the harness through the manifest at all:
`capabilities.env.allow` refuses every credential-shaped name with
[E-CAP-016](../reference/diagnostics.md#e-cap-016), `ANTHROPIC_API_KEY` and `OPENAI_API_KEY` among
them.

## Step 2 — create murmur.yaml

Create a `murmur.yaml` file. `inference.driver.artifact` is required under this transport, every variable the driver's `describe()` requires must appear in `capabilities.env.allow`, and every folder and host it declares its harness needs must be granted:

=== "Claude Code"

    ```yaml
    name: my-capsule
    version: "0.1.0"

    artifacts:
      - name: murmur/driver-claude-code
        version: "{{ v.murmur_driver_claude_code }}"
        runtime: driver
      - name: murmur/tool-read
        version: "{{ v.murmur_tool_read }}"
        runtime: tool
      - name: murmur/tool-write
        version: "{{ v.murmur_tool_write }}"
        runtime: tool

    capabilities:
      env:
        allow:
          - HOME
          - PATH
      harness:
        paths:
          - { path: ~/.claude, access: read-write }
      network:
        allow:
          - api.anthropic.com
      resources:
        memory_bytes: 2147483648   # the RLIMIT_AS the harness runs under; raise it if a turn fails to start

    inference:
      transport: process
      max_turns: 100
      system_prompt_file: ./instructions.md
      driver:
        artifact: murmur/driver-claude-code

    lifecycle:
      conversation: threaded
    ```

=== "Codex CLI"

    ```yaml
    name: my-capsule
    version: "0.1.0"

    artifacts:
      - name: murmur/driver-codex-cli
        version: "{{ v.murmur_driver_codex_cli }}"
        runtime: driver
      - name: murmur/tool-read
        version: "{{ v.murmur_tool_read }}"
        runtime: tool
      - name: murmur/tool-write
        version: "{{ v.murmur_tool_write }}"
        runtime: tool

    capabilities:
      env:
        allow:
          - HOME
          - PATH
      harness:
        paths:
          - { path: ~/.codex, access: read-write }
      network:
        allow:
          - chatgpt.com
          - auth.openai.com
      shell:
        allow:
          - "true"   # grants the host's TLS trust store, which codex verifies chatgpt.com against
      resources:
        memory_bytes: 2147483648   # the RLIMIT_AS the harness runs under; raise it if a turn fails to start

    inference:
      transport: process
      max_turns: 100
      system_prompt_file: ./instructions.md
      driver:
        artifact: murmur/driver-codex-cli

    lifecycle:
      conversation: threaded
    ```

    On Linux a command gets the host's [TLS trust store](../reference/containment.md#trust-store)
    only when both `capabilities.shell.allow` and `capabilities.network.allow` are non-empty.
    Without it every Codex request fails with `invalid peer certificate: UnknownIssuer`. `true` is
    the smallest grant: the model is offered it as a tool that does nothing.

The harness runs under the capsule's class. Each process driver declares what its harness needs beyond that — its login folder and its inference hosts — and the manifest grants them under [`capabilities.harness.paths`](../reference/manifest.md#capabilities-harness) and `capabilities.network.allow`. A need the manifest leaves out refuses the launch with [`E-CAP-021`](../reference/diagnostics.md#e-cap-021), naming it; `mur run --explain-scope` lists every need the driver declares. `mur run` refuses a process driver built against an earlier `murmur:driver` version than `0.7.0` with [`E-WIT-LEVEL-001`](../reference/diagnostics.md#e-wit-level-001) at every containment class. Leave `inference.model` out to run on whatever model your subscription defaults to.

Create an `instructions.md` file next to it with the agent's instructions. That file is the whole of what the agent is told about its job.

## Step 3 — install the artifacts

```bash
mur install
```

--8<-- "includes/mur-pull-info.md"

The driver is resolved like any other artifact. `mur run` then checks it three times before the harness starts, and refuses the launch on the first failure:

| Check | Refused with |
|---|---|
| The artifact exports the process driver interface at the version this `mur` serves | [`E-WIT-LEVEL-001`](../reference/diagnostics.md#e-wit-level-001) for another version, [`E-RUN-029`](../reference/diagnostics.md#e-run-029) for none |
| It loads, and its `describe()` returns usable variable names | [`E-RUN-032`](../reference/diagnostics.md#e-run-032) |
| Every variable `describe()` requires is declared in `capabilities.env.allow` | [`E-CAP-019`](../reference/diagnostics.md#e-cap-019) |

## Step 4 — run a task

Create a `task.md` file with the work you want done, then run the capsule:

```bash
mur run --task task.md
```

```
mur run --task task.md
murmur: url localhost:52222
session: ses_019ed2af53da75c2aefee84ee10c34af
status:  ok
```

The harness's answer is written to `out/result.txt` in the session's [records directory](../reference/workdir.md#records-directory), exactly as on `transport: http`.

## Step 5 — give the agent tools

The harness's own built-in tools are stripped. Murmur stands up a loopback tool server for the run, hands the driver its address and the capsule's tool names, and the driver points the harness at it — so the model is offered the capsule's tools and nothing else, and Murmur executes every call it makes.

Two kinds of entry reach the model this way:

| Declared as | Reaches the model as |
|---|---|
| A `runtime: tool` artifact, such as `murmur/tool-read` | One tool per artifact, under the part of its name after the `/`: `tool-read` |
| A binary in [capabilities.shell.allow](../reference/manifest.md#field-capabilities) | One tool per binary, running in the capsule workdir |

`runtime: driver` and `runtime: hook` artifacts are not offered to the model, on this transport as on the other.

Murmur runs the harness's tool calls concurrently, up to the [concurrent tool call limit](#step-7-know-the-three-fixed-limits), so a long shell command does not hold up the other calls the harness makes while it runs.

The harness gives up on a tool call that takes too long: Claude Code after 60 seconds, measured on 2.1.358. A shell command still running at the [bridged call bound](../reference/manifest.md#bridged-call-bound), 45 seconds unless [`MURMUR_BRIDGE_CALL_SECS`](../reference/roost-api.md#environment-variables) sets another, moves to the background, and the call returns its work id. The agent then follows it with [`background-command`](../reference/runtime-provided-tools.md#background-command), which a capsule with a shell tool always has on this transport:

| Operation | What it does |
|---|---|
| `wait` | Returns once the command exits, or at the longest `wait` with the command still running; it can be called again and again, so a build or test run of any length is followed to its end |
| `output` | Reads the command's whole log in pages of up to 16 KiB, by byte offset |
| `status`, `stop` | Report on the command, or stop it |

The longest `wait` depends on the driver. `murmur/driver-claude-code` keeps it at 45 seconds unless the release's `murmur.yaml` declares [tool_call_limit_secs](../reference/manifest.md#bridged-call-bound), which says how long its harness waits for one call; with `tool_call_limit_secs: 660` one `wait` blocks for up to 9 minutes. The agent reads the longest `wait` in force in the tool's description.

A [lifecycle.shell_grace_secs](../reference/manifest.md#lifecycle-shell-grace-secs) below the bound moves commands to the background sooner; one above it is capped at the bound.

If the harness stops waiting for a call before the bound and closes its connection, a shell command that call started moves to the background at once; its result arrives later as a `completion` task under `after_task: sleep`, and `trace.jsonl` records a `harness_note` for the call.

Every call the harness makes is checked before it runs, in the same order as on `transport: http`:

1. The tool's [input_schema](../reference/manifest.md#input-schema) — refused if the call's input lacks a field the schema lists in `required`.
2. [capabilities.filesystem.read_only](../reference/manifest.md#field-capabilities) — refused if the call writes a protected path.
3. An [`on-tool-call`](../concepts/hooks.md) policy hook, or for a shell command an `on-shell` one, where the capsule declares one — refused if the hook denies the call. [Guard the shell](#guard-the-shell) sets one up.

A refused call never runs. The model is handed a failed tool result carrying the refusal's reason, and `trace.jsonl` records the refusal.

Watch what the harness actually called:

```bash
mur trace show
```

--8<-- "includes/mur-trace-show-info.md"

--8<-- "includes/mur-trace-explore.md"

The session's `harness_start` record names the driver, the harness, the absolute path of the binary spawned, the version it reported, and the capsule tool names the bridge offered. It records no argument values: a driver is free to put the tool server's bearer token in one.

## Step 6 — continue a conversation

`lifecycle.conversation: threaded` maps each A2A context to one harness session. The first task in a context starts a session; every later task in that context resumes it, and the harness — not Murmur — carries the history. Murmur writes no `conversation.jsonl` here.

The mapping lives in a `harness-session.json` file under `~/.murmur/conversations/`. [`mur run --resume`](../reference/cli.md#mur-run) continues from it. The entry is written when a turn ends having produced something — text, a thought, a tool call, or a turn that ran to completion — so a turn interrupted before the harness produced anything leaves nothing behind, and the next task in that context starts a conversation the harness will answer to.

If the harness has lost a conversation Murmur is still naming, the next task in that context fails with [`E-RUN-036`](../reference/diagnostics.md#e-run-036), and every task after it fails the same way. The entry is left exactly as it was: answering from nothing would be memory loss the person never sees. Dropping it is something you ask for, and it is recorded:

=== "From the CLI"

    ```bash
    mur run --context ctx_0193f2 --forget-session --task "carry on"
    ```

=== "Over the A2A door"

    ```bash
    curl -s localhost:41234 \
      -H 'content-type: application/json' \
      -H 'A2A-Version: 1.0' \
      -d '{"jsonrpc":"2.0","id":1,"method":"SendMessage","params":{"message":{"messageId":"m1","contextId":"ctx_0193f2","role":"ROLE_USER","parts":[{"text":"carry on"}],"extensions":["https://docs.murmur.nexus/reference/agent-card/#murmur-door-v1"],"metadata":{"https://docs.murmur.nexus/reference/agent-card/#murmur-door-v1":{"forgetSession":true}}}}}'
    ```

Either way the entry is deleted, the turn runs as a new conversation under the same context id, and the trace records a `harness_session_forgotten` event naming the context, the id that was dropped and who asked. The flag applies to the launch's first task, and the [`forgetSession`](../reference/agent-card.md#forget-session) field to the task its message starts; it goes on a message without a `taskId`. Only this transport has a harness session, so a forget asked of any other capsule is refused: [`E-RUN-039`](../reference/diagnostics.md#e-run-039) from the CLI, `-32602` from the door.

Because the harness holds the history, `--resume-mode compact` has nothing to compact and refuses with [`E-RUN-037`](../reference/diagnostics.md#e-run-037). `context.max_tokens` and `inference.compaction` parse but do nothing: the harness manages its own context.

## Step 7 — know the three fixed limits

Three limits bound a run, and none is a manifest setting.

| Limit | Value | What it bounds |
|---|---|---|
| Inactivity | 600 seconds | How long a run may go with neither a line of harness output nor a tool call before the harness is killed with [`E-RUN-035`](../reference/diagnostics.md#e-run-035). Any output and any tool call start the window again, so a harness that is working is never interrupted for taking a long time. |
| Interrupt grace | 10 seconds | How long a harness that was asked to stop has to end on its own before it is killed. |
| Concurrent tool calls | 16 | How many of the harness's tool calls Murmur runs at once. A call beyond that is refused at once with a failed tool result saying nothing ran; it is not queued. |

---

## Advanced — a full coding capsule

The manifest from Step 2 runs a task. A capsule you hand real coding work to needs a few more
pieces: tools to find and change files, a guard in front of the shell, and the repository's own
instructions.

### What the full manifest adds

| Addition | What it gives the agent | Why it matters here |
|---|---|---|
| `murmur/tool-find` | A regex search across the work folder that skips `target`, `node_modules`, hidden folders and binary files, with a capped result | The harness's own search tools are stripped, so without it the agent searches with `grep` through the shell |
| `murmur/tool-edit`, `murmur/tool-write` | `tool-edit` replaces exact text in an existing file; `tool-write` creates or replaces a whole file | `tool-edit` cannot create a file. Without `tool-write` a new file goes through `bash`, and `hook-diff-summary` never shows it |
| `murmur/tool-code-graph` | Structural queries over a Rust or Python repository: callers, callees, a symbol's definition | Answers "what calls this" without reading files one by one |
| `murmur/hook-diff-summary` | A unified diff of every file `tool-write` and `tool-edit` changed, at the end of each turn | Shows what the agent changed in the work folder |
| `murmur/tool-corpus` | An append-only note store that survives between sessions | Keeps decisions and findings past the end of one conversation |
| `murmur/hook-command-guard` | A policy hook that refuses a shell command matching a rule before it runs | See [Guard the shell](#guard-the-shell) |
| `inference.instruction_files` | Work-folder files appended to the system prompt at launch | The harness's own `CLAUDE.md` or `AGENTS.md` does not load on this transport; this is how the repository's instructions reach the agent. A listed file that does not exist is skipped |
| `capabilities.shell.allow` | One tool per binary, run in the work folder | The commands a coding agent needs: `git`, the file utilities, `python3` |
| `capabilities.shell.strip_env` | Removes matching variables from what the shell commands and the harness see | Keeps an API key set in your shell from reaching the harness when you [run it unconfined](#run-it-unconfined) |
| `lifecycle.task_acceptance: queue`, `after_task: sleep` | Tasks wait in a queue of up to `queue_depth` while one runs, and the capsule stays up between them | A long-running capsule you keep sending work to |

### Guard the shell { #guard-the-shell }

`capabilities.shell.allow` decides which programs may run, not what they are run with: a capsule
that may run `rm` and `git` may also run `rm -rf ~` and `git push --force`.
`murmur/hook-command-guard` is a second gate in front of it. It binds to `on-shell` with
`commit_policy: deny`, which makes it a [policy hook](../concepts/hooks.md#policy-hooks): every
shell command the harness asks for is put to it before it runs, on this transport as on
`transport: http`.

The guard has no built-in rules — an empty `config:` allows everything. Each rule names a program
and the arguments that make it dangerous, and a `reason` the agent is shown instead of the
command's output, so it can change course:

| Config key | Refuses |
|---|---|
| `deny_programs` | A program outright, such as `mkfs` |
| `rules` | A program with argument conditions: `all_flags`, `any_flag`, `subcommand`, `path_is`, `any_arg`, with `unless` for an exception |
| `patterns` | A regular expression over the command line, for what a rule cannot say, such as a download piped into a shell |
| `on_unclear` | What to do with a command the guard cannot read, such as `eval "$X"`: `deny`, the default, or `allow` |

A refused command never runs, and `trace.jsonl` records a `call_denied` line naming the hook and
the reason. The guard stops accidents and plain misuse, not a determined agent: a script the agent
writes and then runs, or code handed to `python3 -c`, is not read. The artifact's
[README](https://github.com/murmur-nexus/murmur-artifacts/tree/main/hooks/hook-command-guard)
lists every rule key and limit.

### Python's standard library

On a contained capsule, `python3` reads its standard library from outside the work folder. On Linux
the runtime grants CPython the folders it reports on its import path
([Derived interpreter runtimes](../reference/containment.md#derived-interpreter-runtime)). Where
it does not, name them under `capabilities.shell.interpreter_runtime` — they are specific to the
host, so they are not in the manifest below. [Unconfined](#run-it-unconfined), it reads them as you do and needs no grant.

### Run it unconfined { #run-it-unconfined }

When the capsule is your own coding agent on your own machine, you can run it the way a local
coding agent runs — as you:

```bash
mur run --unconfined --task task.md
```

The harness and every shell command then run with your `HOME`, your environment, your files and
network, and `sudo` wherever your sudoers allows it. The agent uses your toolchains, caches, git
configuration and SSH keys without a grant for each. `mur run` prints
[`warning[W-SEC-036]`](../reference/diagnostics.md#w-sec-036) to say so. To make it every launch's
default, set `containment: unconfined` in `~/.murmur/config.yaml`.

| Still on | Gone |
|---|---|
| The trace, the spend ceilings, `inference.max_turns`, the `shell.allow` check, `filesystem.read_only` and policy hooks such as the command guard | The network namespace, seccomp, Landlock, `no_new_privs`, the session's own home folder and the stripped environment |

Three things change how you write the manifest for it:

| Point | What to do |
|---|---|
| The harness grants are still checked | Keep `capabilities.harness.paths` and `capabilities.network.allow`: a launch without them is refused with `E-CAP-021`, unconfined or not, though nothing confines the harness to them |
| Your whole environment reaches the harness | An `ANTHROPIC_API_KEY` or `OPENAI_API_KEY` exported in your shell can bill that key instead of your subscription. List them in `capabilities.shell.strip_env`, as the manifest below does. Claude Code prints `W-SEC-031` when a turn bills a key; Codex says nothing |
| The command guard is the main gate | With no kernel boundary, a `hook-command-guard` rule is what stands between the agent and `rm -rf ~` |

Only you choose the stance: a manifest cannot, and a manifest or config that declares a
containment floor refuses it with [`E-RUN-059`](../reference/diagnostics.md#e-run-059). It is
refused as root, with [`E-RUN-063`](../reference/diagnostics.md#e-run-063), and never spreads to a
capsule your capsule delegates to. [Run a capsule on the host](run-capsule-on-the-host.md) covers it
in full.

### The full manifest

```yaml
name: my-coding-capsule
version: "1.0.0"

artifacts:
  - name: murmur/driver-claude-code
    runtime: driver
    version: "{{ v.murmur_driver_claude_code }}"
  - name: murmur/tool-read
    runtime: tool
    version: "{{ v.murmur_tool_read }}"
  - name: murmur/tool-edit
    runtime: tool
    version: "{{ v.murmur_tool_edit }}"
  - name: murmur/tool-write
    runtime: tool
    version: "{{ v.murmur_tool_write }}"
  - name: murmur/tool-find
    runtime: tool
    version: "{{ v.murmur_tool_find }}"
  - name: murmur/tool-code-graph
    runtime: tool
    version: "{{ v.murmur_tool_code_graph }}"
  - name: murmur/hook-diff-summary
    runtime: hook
    version: "{{ v.murmur_hook_diff_summary }}"
    capabilities:
      filesystem:
        scope: "."
  - name: murmur/tool-corpus
    runtime: tool
    version: "{{ v.murmur_tool_corpus }}"
    capabilities:
      state: {}
    config:
      config_version: 1
      read_recent: { default: 10, max: 50 }
      search: { default_k: 5, max_k: 25 }
      prefix_map: { session-note: snt }
      types:
        note:
          schema_version: 1
          schema:
            type: object
            required: [text]
            properties:
              text: { type: string }
              tags: { type: array, items: { type: string } }
            additionalProperties: false
  - name: murmur/hook-command-guard
    runtime: hook
    version: "{{ v.murmur_hook_command_guard }}"
    config:
      on_unclear: deny
      deny_programs: [mkfs, "mkfs.*", mke2fs, wipefs]
      rules:
        - name: recursive-force-delete
          program: rm
          all_flags: [[-r, -R, --recursive], [-f, --force]]
          reason: "rm -rf deletes without asking. Delete the files you mean by name, or ask the operator."
        - name: delete-system-path
          program: rm
          any_flag: [[-r, -R, --recursive]]
          path_is: ["/", "~", /bin, /boot, /etc, /home, /lib, /opt, /usr, /var]
          reason: "A recursive delete of the root, the home folder or a system folder."
        - name: force-push
          program: git
          subcommand: push
          any_flag: [[-f, --force], --force-with-lease, --force-if-includes, --mirror]
          reason: "A force push rewrites the remote's history. Push without force, or ask the operator."
        - name: force-push-refspec
          program: git
          subcommand: push
          any_arg: ['^\+']
          reason: "A refspec starting with + force-pushes that branch."
        - name: push-to-main
          program: git
          subcommand: push
          any_arg: ['^\+?([^:]*:)?(refs/heads/)?(main|master)$']
          reason: "Pushing to main or master is the operator's step. Push a feature branch instead."
      patterns:
        - pattern: '(curl|wget)\b[^|;&\n]*\|\s*(sudo\s+(-\S+\s+)*)?(env\s+)?(ba|da|z|k)?sh\b'
          reason: "A download piped into a shell runs code nobody has read. Download it, read it, then run it."

capabilities:
  env:
    allow:
      - HOME
      - PATH
  harness:
    paths:
      - { path: ~/.claude, access: read-write }
  network:
    allow:
      - api.anthropic.com
  shell:
    allow:
      - bash
      - git
      - cat
      - ls
      - head
      - tail
      - wc
      - grep
      - find
      - sed
      - diff
      - cp
      - mv
      - rm
      - mkdir
      - python3
    strip_env:
      - ANTHROPIC_API_KEY
      - OPENAI_API_KEY
  resources:
    memory_bytes: 2147483648

inference:
  transport: process
  max_turns: 100
  system_prompt_file: ./instructions.md
  instruction_files: [AGENTS.md, CLAUDE.md]
  driver:
    artifact: murmur/driver-claude-code

lifecycle:
  task_acceptance: queue
  queue_depth: 8
  after_task: sleep
  conversation: threaded
```

It declares no compaction hook and no `context.max_tokens`: both are inert under this transport, and a manifest that named them would promise a mechanism that never runs. Nor does it set `lifecycle.shell_grace_secs` above 45: on this transport the [bridged call bound](../reference/manifest.md#bridged-call-bound) caps it. For Codex, swap the driver entry and the `harness` and `network` grants for the ones in the Codex CLI tab of Step 2; this manifest's `shell.allow` already carries the trust store.

---

## Summary

| Manifest setting | Effect |
|---|---|
| `inference.transport: process` | Drives a harness CLI as a subprocess instead of calling a provider API |
| `inference.driver.artifact` | Required — names the process driver for that harness |
| `inference.command` | Overrides the executable the driver's `describe()` names |
| `capabilities.env.allow` | The whole environment the harness sees; every variable the driver requires must appear, or the launch is refused with `E-CAP-019` |
| `capabilities.harness.paths`, `capabilities.network.allow` | Grant the login folder and hosts the driver declares its harness needs; a missing one refuses the launch with `E-CAP-021` |
| `capabilities.shell.allow` | Each binary becomes one tool the model may call through Murmur |
| A tool's `input_schema` `required` list, `capabilities.filesystem.read_only`, an `on-tool-call` policy hook | All three govern every tool call the harness makes, the same way they govern one on `transport: http` |
| `lifecycle.conversation: threaded` | Each A2A context resumes one harness session; the harness holds the history |
| `inference.instruction_files` | Brings the repository's `AGENTS.md` or `CLAUDE.md` into the system prompt, since the harness's own does not load |
| `murmur/hook-command-guard` | An `on-shell` policy hook that refuses a shell command matching a rule before it runs |
| `mur run --unconfined` | Runs the harness and shell commands as you; trace, ceilings and policy hooks stay on; `strip_env` keeps an API key out of the harness |
| `inference.max_session_tokens` | Enforced against the harness's own reported counts; the run stops at the first turn that reaches it |
| `context.max_tokens`, `inference.compaction` | Parse but do nothing; the harness manages its own context |
| Inactivity limit, 600 seconds | Fixed; a silent harness is killed with `E-RUN-035` |
| Interrupt grace, 10 seconds | Fixed; a harness asked to stop is killed after it |
| `spend.machine_tokens_per_day` | Counts this capsule's turns too, from the same reported counts |
| Token counts in the trace | The harness's own report, relayed by the driver; absent for a driver that reports none |
