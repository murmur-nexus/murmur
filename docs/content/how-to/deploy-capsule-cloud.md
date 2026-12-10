# How to deploy a capsule to the cloud

!!! warning "Beta feature"

    `mur deploy` is a beta feature and is hidden by default. Enable it first with
    `mur beta enable mur-deploy`. The same flag also enables `mur deploy ls` and the
    teardown counterpart `mur destroy` (both used below) — they are gated together.
    Every release after 0.14.0 includes `mur-deploy`; `mur beta list` shows whether yours does.
    Behavior and flags may change in future releases.

`mur deploy run` uploads your capsule files to an existing VM via SSH, starts the capsule, and returns a public A2A endpoint. You create and manage the VM through your cloud provider's dashboard — `mur deploy run` never provisions or terminates VMs on your behalf.

The relevant manifest options are:

| Option | Controls |
|---|---|
| [deploy.mur_version](../reference/manifest.md#field-deploy) | Pins the exact `mur` binary version installed on the VM |
| [inference.driver.artifact](../reference/manifest.md#field-inference) | Inference driver — required for agent capsules |
| [inference.system_prompt_file](../reference/manifest.md#inference-system-prompt) | Local file uploaded alongside the manifest as the system prompt |
| [lifecycle.task_acceptance](../reference/manifest.md#lifecycle-task-acceptance) | Whether the deployed capsule accepts incoming A2A tasks |
| [lifecycle.after_task](../reference/manifest.md#lifecycle-after-task) | What the capsule does after a task completes |

---

## Prerequisites

- A working agent capsule that runs locally with `mur run` (an `inference` block is required)
- A VM you have created through your cloud provider, with SSH access and a public IP address

---

## Step 1 — create a VM

Log in to your cloud provider's control panel and create a new Linux VM. Supported providers include Hostinger, Hetzner, DigitalOcean, AWS, and any other provider that gives you SSH access and a public IP.

Choose **Ubuntu 22.04 LTS or 24.04 LTS** as the operating system. All major providers offer it. Other distributions (Debian, Rocky Linux, AlmaLinux, Fedora Cloud) also work. Alpine Linux is only compatible if you build `mur` with the `x86_64-unknown-linux-musl` target.

Make a note of the VM's public IP address before continuing.

---

## Step 2 — pin the mur version (recommended)

Add a `deploy:` block with a `mur_version` field to your `murmur.yaml`:

```yaml
name: my-agent
version: "0.1.0"

deploy:
  mur_version: "X.Y.Z"

artifacts:
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    gateway:
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}

inference:
  transport: http
  model: {{ v.model_anthropic }}
  driver:
    artifact: murmur/driver-anthropic
```

When `deploy.mur_version` is set, `mur deploy run` downloads that exact binary from GitHub releases and caches it at `~/.murmur/bin/mur-{version}-linux-x86_64`. Subsequent deploys with the same version skip the download entirely.

If `deploy.mur_version` is omitted, the version of the `mur` binary running on your machine is used instead. `mur run` reads nothing in `deploy:`, so the pin has no effect on local runs.

Pin a release that has `mur precompile`. With an older one the deploy prints [`W-DEPLOY-001`](../reference/diagnostics.md#w-deploy-001) and the capsule compiles its artifacts on its first launch.

---

## Step 3 — deploy

```bash
mur deploy run \
  --host 1.2.3.4 \
  --manifest ./murmur.yaml \
  --env ANTHROPIC_API_KEY=sk-ant-...
```

`mur deploy run` shows every step upfront as pending `·` before any work starts.
Steps use a two-level hierarchy: the group header at level 1, individual items indented at level 2.
When a group finishes, the level-2 items collapse — only the checkmarked summary stays.

Initial state (everything pending):

```text
  · ↓ 1 artifact  1 to fetch
      · ↓ murmur/driver-anthropic@{{ v.murmur_driver_anthropic }}
  · ↓ mur vX.Y.Z
  · SSH
  · ↑ mur binary
  · ↑ files
  · ↑ 1 artifact
      · ↑ murmur/driver-anthropic@{{ v.murmur_driver_anthropic }}
  · ⚙ compile 1 artifact
  · → start capsule
```

During downloads, each artifact being fetched shows a bytes / total bar:

```text
  ⠸ ↓ 1 artifact
      ⠸ ↓ murmur/driver-anthropic@{{ v.murmur_driver_anthropic }}  1.38 MiB/2.90 MiB  [██████░░░░░░]
  · ↓ mur vX.Y.Z
  ...
```

After each group completes, level-2 items collapse. SSH disappears once the VM answers, before the first upload. `⚙ compile` counts what the VM's `mur precompile` did with each artifact:

```text
  ✓ ↓ 1 artifact  3 MB
  ✓ ↓ mur vX.Y.Z  cached
  ✓ ↑ mur binary  59 MB
  ✓ ↑ murmur.yaml
  ✓ ↑ 1 artifact  3 MB
  ✓ ⚙ compile 1 artifact  1 compiled · 0 stored · 0 not wasm · 0 failed  0.5s
  ✓ → capsule  started · port 9000

  ┌──────────────────────────────────────────────────────┐
  │  ∞  my-agent                                         │
  │                                                      │
  │  url         http://1.2.3.4:9000                     │
  │  port        9000                                    │
  │  deployment  dep_01954a3b7c2d7e8f9a0b1c2d3e4f5a6b    │
  │  time        47s                                     │
  └──────────────────────────────────────────────────────┘
```

Progress goes to stderr and the box to stdout. Save the deployment ID from the box — you will need it for `mur destroy`. When stdout is not a terminal, or with `--json`, deploy prints the same facts [without the box](../reference/cli.md#mur-deploy-run-output).

One host holds one deployment: a second `mur deploy run` to the same `--host` is refused with [`E-DEPLOY-012`](../reference/diagnostics.md) until you [destroy the first](#step-7-tear-the-deployment-down) or add `--replace`.

### All flags

| Flag | Default | Description |
|---|---|---|
| `--host` | *(required)* | VM public IP address or hostname |
| `--manifest` | `./murmur.yaml` | Path to the capsule manifest |
| `--ssh-user` | `root` | SSH login user: `root`, or a user with passwordless `sudo`. AWS, GCP and Azure Ubuntu images log in as `ubuntu` |
| `--ssh-key` | *(SSH agent)* | Path to SSH private key; falls back to SSH agent / `~/.ssh/id_*` |
| `--mur-binary` | *(auto-download)* | Path to a pre-built Linux x86_64 `mur` binary; skips the GitHub download |
| `--env` | *(none)* | `KEY=VALUE` environment variable for `mur run` on the VM; repeat for multiple |
| `--env-file` | *(auto-detect)* | Path to a `.env` file; `KEY=VALUE` or `export KEY=VALUE`; `#` comments ignored. If neither `--env` nor `--env-file` is passed, `.env` next to the manifest is loaded automatically |
| `--workdir` | *(none)* | Local directory to upload as the capsule working directory |
| `--deploy-platform` | `linux-x86_64` | Platform of the VM; picks the `mur` binary uploaded to it |
| `--no-precompile` | *(off)* | Skip compiling the uploaded WASM artifacts on the VM; the capsule compiles them on its first launch instead |
| `--port` | the manifest's `network.internal_port`, else one the OS assigns | Port the capsule is published on |
| `--json` | *(off)* | Print one JSON object on stdout and draw no progress |
| `--replace` | *(off)* | Tear down the deployment already on `--host`, as `mur destroy` does, then deploy |

### What `mur deploy run` does

1. Parses the manifest and resolves every declared artifact — fails immediately if any artifact is unavailable, before touching the network
2. Checks that every file referenced by the manifest (e.g. `inference.system_prompt_file`) exists locally — fails immediately if any file is missing
3. Validates every `--env` entry; a missing `=` or empty key causes an immediate exit. A `--host` that already has a deployment is refused here unless `--replace` is given
4. Resolves the `mur` binary: uses `deploy.mur_version` from the manifest if set, otherwise the running version; downloads and caches if not already cached. With `--replace`, the old deployment is then torn down
5. Waits up to 30 seconds for the login to work; a refused login fails at once with the server's own message and the `--ssh-user` to try
6. Checks that the login user is root or has passwordless `sudo`; any other user is refused before anything is uploaded
7. Uploads the `mur` binary, the manifest, any manifest-referenced local files, the optional workdir and all pre-staged artifacts to a temporary directory in the login user's home, then installs them as root: the binary at `/usr/local/bin/mur`, the capsule's files in `/root/mur-{short_id}/` and the artifacts in `/root/.murmur/artifacts/`
8. Writes env vars to `/root/mur-{short_id}/.env` with mode `600`; env vars come from `--env`, `--env-file`, or `.env` next to the manifest (auto-detected); skipped when none are set
9. Removes the temporary upload directory
10. Sources `/root/mur-{short_id}/.env` (if present) and runs [`mur precompile`](../reference/cli.md#mur-precompile) over the uploaded artifacts with the VM's own `mur`, so the capsule's first launch loads them compiled; about half a second for a small capsule, taken off the start that follows. Skipped with `--no-precompile`. A VM that cannot precompile prints [`W-DEPLOY-001`](../reference/diagnostics.md#w-deploy-001) and the deploy continues
11. Sources `/root/mur-{short_id}/.env` (if present) and starts `mur run --manifest <path> --json`; waits up to 120 seconds for startup
12. Appends the deployment record to `~/.murmur/deployments.json`

Steps 1–4 all run locally before any SSH connection. A bad manifest, missing artifact, missing file, or malformed `--env` entry causes `mur deploy run` to exit with a clear error message and no VM interaction.

---

## Step 4 — verify the agent card

Once `mur deploy run` returns, the capsule's A2A endpoint is publicly reachable. Confirm it is alive by fetching the agent card:

```bash
curl http://1.2.3.4:9000/.well-known/agent-card.json
```

A 200 response confirms the capsule is running:

```json
{
  "name": "my-agent",
  "description": "Murmur capsule my-agent 0.1.0",
  "version": "0.1.0",
  "supportedInterfaces": [
    { "url": "http://localhost:9000", "protocolBinding": "JSONRPC", "protocolVersion": "1.0" }
  ],
  "capabilities": {
    "streaming": true,
    "pushNotifications": false,
    "extendedAgentCard": false,
    "extensions": [
      {
        "uri": "https://docs.murmur.nexus/reference/agent-card/#murmur-door-v1",
        "description": "Every JSON-RPC method this door answers, A2A methods and murmur's own alike, the murmur ones named murmur.<Method>; whether it accepts tasks from peer capsules; and the forgetSession field a message's metadata may carry under this URI.",
        "required": false,
        "params": {
          "methods": ["SendMessage", "SendStreamingMessage", "murmur.WatchSession", "GetTask", "ListTasks", "CancelTask", "SubscribeToTask", "murmur.StopSession"],
          "peerTasks": false
        }
      },
      {
        "uri": "https://docs.murmur.nexus/reference/agent-card/#murmur-capsule-v1",
        "description": "The session answering this address and what the capsule may do. Served only to authenticated callers once the door authenticates.",
        "required": false,
        "params": {
          "sessionId": "ses_019f01a940ce7761854e768ecbe3d399",
          "tools": [],
          "shell": false,
          "network": false,
          "planes": []
        }
      },
      {
        "uri": "https://docs.murmur.nexus/reference/streaming-protocol/#murmur-stream-v1",
        "description": "The murmur frames this capsule writes in addition to the A2A v1.0 events: sent on SendStreamingMessage and SubscribeToTask when the request's A2A-Extensions header names this URI, and always on murmur.WatchSession. Each is carried in a StreamResponse under metadata keyed by this URI.",
        "required": false,
        "params": {
          "frames": ["text", "thinking", "tool-call-started", "tool-call-progress", "artifact", "gap", "lagged", "connection-ack", "capsule-closed"]
        }
      }
    ]
  },
  "securitySchemes": {},
  "securityRequirements": [],
  "defaultInputModes": ["text/plain", "application/json"],
  "defaultOutputModes": ["text/plain", "application/json"],
  "skills": [
    {
      "id": "task",
      "name": "Run a task",
      "description": "Runs one task given as a text message and reports its outcome.",
      "tags": ["task"]
    }
  ]
}
```

The card names the address the capsule's listener answers on inside the VM, `localhost:9000`;
reach it from outside at the VM's public IP. See [Agent Card](../reference/agent-card.md) for what
each key means.

---

## Step 5 — send a task

The deployed capsule accepts standard A2A messages at its public URL. Send a task the same way you would to a local capsule:

```bash
curl -s -X POST http://1.2.3.4:9000 \
  -H "Content-Type: application/json" \
  -H "A2A-Version: 1.0" \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "SendMessage",
    "params": {
      "message": {
        "messageId": "msg-001",
        "role": "ROLE_USER",
        "parts": [{"text": "Hello from the cloud."}]
      }
    }
  }'
```

The door answers once the task has finished, with the task and its answer in its `response`
artifact. Add `"configuration": {"returnImmediately": true}` to `params` to be answered as soon as
the task is accepted instead, then poll `GetTask` — see
[Agent Card: Answers](../reference/agent-card.md#send-message-response). See
[Connect two capsules with A2A messaging](./capsules-a2a-messaging.md) for the full message protocol.

Under the default [`lifecycle`](../reference/manifest.md#lifecycle-task-acceptance), `task_acceptance: single` with `after_task: exit`, the capsule runs one incoming task and then exits. To keep a deployed capsule answering task after task, declare `task_acceptance: queue` with `after_task: sleep`. Under `task_acceptance: none` the door does not serve `SendMessage`.

---

## Step 6 — list deployments

```bash
mur deploy ls
```

```text
DEPLOYMENT_ID                           PROVIDER      REGION        STATUS                 URL
---------------------------------------------------------------------------------------------------------------
dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b    manual                      running                http://1.2.3.4:9000
```

`mur deploy ls` asks each capsule whether it is there, from your machine:

| `STATUS` | Meaning |
|---|---|
| `running` | The capsule answered |
| `not answering` | The VM answered, but no capsule did: it has exited, or it is stuck |
| `unknown (unreachable)` | The VM could not be reached |

`mur deploy ls --no-check` contacts nothing and shows the status recorded at deploy time.

---

## Step 7 — tear the deployment down

When you no longer need a deployment, destroy it:

```bash
mur destroy dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b
```

```text
stopped mur-dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b.service on 1.2.3.4
removed 1 port forwarding rule for port 9000
removed the ufw rule allowing 9000/tcp
removed /root/mur-5f6a7b on 1.2.3.4 (the deployment's files and .env)
removed record dep_01954a3b5c7d8e9f0a1b2c3d4e5f6a7b
```

If something on the VM cannot be removed, `mur destroy` says what and why and keeps the deployment listed, so you can run it again. See [`mur destroy`](../reference/cli.md#mur-destroy). The VM itself keeps running: delete it from your cloud provider's dashboard.

---

## Reference: using a system prompt file

If your capsule reads its system prompt from a file rather than inline YAML, set `inference.system_prompt_file` in your manifest:

```yaml
inference:
  transport: http
  model: {{ v.model_anthropic }}
  system_prompt_file: instructions.md
  driver:
    artifact: murmur/driver-anthropic
```

`mur deploy run` automatically detects `instructions.md` as a referenced local file, verifies it exists before attempting any SSH connection, and uploads it alongside the manifest to the remote deploy directory. No additional flags required.

---

## Reference: passing environment variables

Use `--env KEY=VALUE` to inject runtime secrets — API keys, tokens, database URLs — into the capsule's environment on the VM. Pass one flag per variable:

```bash
mur deploy run \
  --host 1.2.3.4 \
  --manifest ./murmur.yaml \
  --env ANTHROPIC_API_KEY=sk-ant-... \
  --env DATABASE_URL=postgres://user:pass@host/db
```

Or point to a `.env` file with `--env-file`:

```bash
mur deploy run --host 1.2.3.4 --env-file ./secrets.env
```

If neither `--env` nor `--env-file` is provided, `mur deploy run` looks for a `.env` file in the same directory as the manifest and loads it automatically when found. This means running `mur deploy run --host 1.2.3.4` from a project folder that has a `.env` file works with no extra flags.

Both `KEY=VALUE` and `export KEY=VALUE` formats are accepted; the `export ` prefix is stripped automatically.

In the manifest, reference variables with `${VAR_NAME}`:

```yaml
artifacts:
  - name: murmur/driver-anthropic
    version: "{{ v.murmur_driver_anthropic }}"
    runtime: driver
    gateway:
      endpoint: https://api.anthropic.com
      api_key: ${ANTHROPIC_API_KEY}
```

When the capsule starts, `mur run` reads `ANTHROPIC_API_KEY` from its environment and substitutes it wherever `${ANTHROPIC_API_KEY}` appears in the manifest. If the variable is not set, `mur run` exits with `E-MAN-003`.

`mur deploy run` writes all `--env` values to `/root/mur-{short_id}/.env` on the VM with mode `600` and sources that file before starting `mur run`. Values travel as a file rather than on a command line, so values that contain spaces, equals signs, newlines, or shell metacharacters are preserved exactly. When no `--env` flags are passed, no `.env` file is written.

Every `--env` entry is validated before any SSH connection is made. An entry with no `=` or an empty key causes `mur deploy run` to exit immediately with an error.

---

## Reference: using a pre-built binary

If you have already built a Linux `mur` binary — for example, on a CI server — pass it directly instead of letting `mur deploy run` download one:

```bash
mur deploy run \
  --host 1.2.3.4 \
  --manifest ./murmur.yaml \
  --mur-binary ./target/x86_64-unknown-linux-musl/release/mur
```

To build the musl binary locally:

```bash
rustup target add x86_64-unknown-linux-musl
CARGO_PROFILE_DEV_DEBUG=0 cargo build --release \
  --target x86_64-unknown-linux-musl \
  -p murmur-cli
```

!!! note "musl vs glibc"
    `x86_64-unknown-linux-musl` produces a fully static binary that runs on every Linux distribution including Alpine. `x86_64-unknown-linux-gnu` (glibc) works on Ubuntu, Debian, Rocky, and AlmaLinux, but fails on Alpine.

---

## Summary

| Feature | Detail |
|---|---|
| Command | `mur deploy run --host <IP> --manifest <path>` |
| Progress | All steps shown upfront as pending; each activates in turn; artifact downloads show bytes/total bar; artifact uploads run in parallel (stderr) |
| Output | Summary box on stdout showing url, port, deployment ID and elapsed time; plain lines when piped |
| VM management | You create and delete VMs through your cloud provider; `mur deploy run` never provisions or terminates VMs |
| Recommended OS | Ubuntu 22.04 LTS or 24.04 LTS |
| mur binary | Auto-downloaded from GitHub releases; pin with `deploy.mur_version` in the manifest |
| Manifest files | `inference.system_prompt_file` and any other referenced local files are uploaded automatically |
| Env vars | `--env KEY=VALUE` (repeatable) · `--env-file <path>` · auto-loads `.env` next to the manifest if neither flag is passed |
| Artifact pre-staging | All manifest artifacts are resolved and uploaded before the capsule starts |
| Timeout | 30s SSH wait + 120s capsule startup wait |
| State file | `~/.murmur/deployments.json` — appended on deploy, entry removed on `mur destroy` |
| Health check | `GET {url}/.well-known/agent-card.json` returns 200 when the capsule is alive |
| Tear down | `mur destroy <deployment_id>` stops the capsule's service, removes its port forwarding, `ufw` rule and files on the VM, then the tracking entry; it never deletes the VM, so delete that from your provider dashboard |
| List | `mur deploy ls` — every entry in `~/.murmur/deployments.json`, with whether its capsule answers now (`running`, `not answering`, `unknown (unreachable)`) |
