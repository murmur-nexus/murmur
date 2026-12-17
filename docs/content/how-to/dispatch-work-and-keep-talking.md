# How to dispatch work and keep talking

A capsule that hands a task to a sub-capsule with `delegate-task` waits for the answer before its
own task ends, so the person talking to it waits too. With `dispatch-task` the capsule hands the
work over, ends its task at once, and answers the next message while the sub-capsule works. When
the sub-capsule finishes, its outcome arrives in the same conversation as a new task, and the
capsule reads it there.

The relevant manifest options are:

| Option | Controls |
|---|---|
| [capabilities.spawn.allow](../reference/manifest.md#field-capabilities) | The sub-capsules the capsule may hand work to |
| [capabilities.spawn.dispatch](../reference/manifest.md#field-capabilities) | Whether the capsule also gets `dispatch-task` |
| [lifecycle.task_acceptance](../reference/manifest.md#lifecycle-task-acceptance) | Whether the capsule takes more than one task |
| [lifecycle.after_task](../reference/manifest.md#lifecycle-after-task) | Whether the capsule stays up after a task |
| [lifecycle.conversation](../reference/manifest.md#lifecycle-conversation) | Whether the outcome's task sees the conversation that dispatched it |
| [lifecycle.delegation_deadline_secs](../reference/manifest.md#lifecycle-delegation-deadline-secs) | How long a dispatched sub-capsule may run |

---

## Step 1 — write the sub-capsule

Create a folder `researcher/` and a `murmur.yaml` file in it. The sub-capsule takes one task and
exits, which is when it reports its outcome:

```yaml
name: researcher
version: "0.1.0"
runtime: capsule
execution: static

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

lifecycle:
  task_acceptance: single
  after_task: exit
```

Build it and install it into the global store, where it is `local/researcher`:

```bash
cd researcher
mur build
mur install -g ./researcher-0.1.0.mur.zip
cd ..
```

---

## Step 2 — write the dispatching capsule

Create a folder `assistant/` and a `murmur.yaml` file in it:

```yaml
name: assistant
version: "0.1.0"
runtime: capsule
execution: static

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
  system_prompt: |
    When asked to research something, hand it to researcher with dispatch-task,
    tell the user it is under way, and end your turn.

capabilities:
  spawn:
    allow: [local/researcher]
    dispatch: true

lifecycle:
  task_acceptance: queue
  after_task: sleep
  conversation: threaded
  delegation_deadline_secs: 900
```

| Field | Why |
|---|---|
| `spawn.allow` | Names the one capsule `dispatch-task` may start. The model calls it by its bare name, `researcher` |
| `spawn.dispatch: true` | Adds `dispatch-task` beside `delegate-task` |
| `task_acceptance: queue` with `after_task: sleep` | The outcome arrives as a task after the dispatching one has ended, so the capsule must stay up and take it. Any other pair is refused at launch with [`E-RUN-074`](../reference/diagnostics.md#e-run-074) |
| `conversation: threaded` | The outcome's task continues the conversation, so the model knows what it dispatched and why |
| `delegation_deadline_secs: 900` | A researcher still running after 15 minutes is ended, and that `terminated` outcome arrives instead |

Store the provider key in the global config, where the capsule, its sub-capsule and `mur-roost`
each read it:

```bash
mur config set -g credentials.ANTHROPIC_API_KEY <your key>
```

Install the driver, then build the capsule and install it into the global store, where it is
`local/assistant`. `mur-roost` reads the capsule's grants from that copy, so build and install it
again after you change `capabilities`:

```bash
cd assistant
mur install
mur build
mur install -g ./assistant-0.1.0.mur.zip
```

--8<-- "includes/mur-pull-info.md"

---

## Step 3 — start the daemon and the capsule

Every delegation is refereed by `mur-roost`. Start it, letting `local/assistant` register:

```bash
mur-roost --port 7700 --spawn-allow local/assistant
```

In a second terminal, in `assistant/`, start the capsule:

```bash
MURMUR_ROOST_URL=http://127.0.0.1:7700 mur run
```

```
murmur: url localhost:52222
session: ses_019ed2af53da75c2aefee84ee10c34af
```

Set the port you see:

```bash
PORT=52222
```

---

## Step 4 — dispatch, then keep talking

Send the first message:

```bash
curl -s -X POST http://localhost:$PORT \
  -H "Content-Type: application/json" \
  -H "A2A-Version: 1.0" \
  -d '{
    "jsonrpc": "2.0", "id": 1, "method": "SendMessage",
    "params": {"message": {"messageId": "msg-001", "contextId": "ctx-001", "role": "ROLE_USER",
      "parts": [{"text": "Research how the three largest cloud providers price egress."}]}}
  }'
```

The model calls `dispatch-task`, which returns as soon as the researcher is running and holding its
task. The task ends `TASK_STATE_COMPLETED` with the model's reply that the research is under way.

Send a second message in the same conversation while the researcher works:

```bash
curl -s -X POST http://localhost:$PORT \
  -H "Content-Type: application/json" \
  -H "A2A-Version: 1.0" \
  -d '{
    "jsonrpc": "2.0", "id": 2, "method": "SendMessage",
    "params": {"message": {"messageId": "msg-002", "contextId": "ctx-001", "role": "ROLE_USER",
      "parts": [{"text": "Meanwhile, what is a reasonable monthly egress budget for a small team?"}]}}
  }'
```

It is answered at once. Cancelling the first task with `CancelTask` would not stop the researcher
either; only the end of the session does.

---

## Step 5 — read the outcome

When the researcher finishes, the capsule runs a new task in `ctx-001`. Watch the session from its
start with [`murmur.WatchSession`](../reference/streaming-protocol.md):

```bash
curl -s -N -X POST http://localhost:$PORT \
  -H "Content-Type: application/json" \
  -H "A2A-Version: 1.0" \
  -H "Last-Event-ID: 0" \
  -d '{"jsonrpc": "2.0", "id": 3, "method": "murmur.WatchSession", "params": {}}'
```

The third task in the stream is the outcome's. Its first status message names the delegation:

```text
delegation dlg_019ed2b0c4a17e53b2d1f0a9e8c7b6a5 to researcher@0.1.0 ended ok
```

Press `Ctrl-C` to stop watching.

The model reads the researcher's answer as one message opening
`[dispatch-task] delegation dlg_… to researcher@0.1.0 ended ok:`, with the answer under `result:`,
and its reply is the task's answer. A researcher that failed, crashed or hit the deadline arrives
the same way, with that status in place of `ok`.

To see the delegation in the trace, stop the capsule with `Ctrl-C` and run:

```bash
mur trace show
```

--8<-- "includes/mur-trace-show-info.md"

--8<-- "includes/mur-trace-explore.md"

---

## Summary

| Feature / setting | How it works |
|---|---|
| `capabilities.spawn.dispatch: true` | Adds `dispatch-task` beside `delegate-task`, for the capsules in `capabilities.spawn.allow` |
| `dispatch-task` | Returns once the sub-capsule holds its task; the task that called it ends without waiting |
| The outcome | Arrives as a new task in the same conversation, after anything already queued, and opens `[dispatch-task] delegation …` |
| Cancelling or ending the dispatching task | Leaves the sub-capsule running |
| The end of the session | Ends every dispatched sub-capsule still running |
| `lifecycle.task_acceptance: queue` with `after_task: sleep` | Required; any other pair is refused with `E-RUN-074` |
| `lifecycle.delegation_deadline_secs` | Ends a sub-capsule still running at the deadline; its `terminated` outcome arrives as a task |

For every field of the result, the outcome's message and the trace lines, see
[Dispatching a task](../reference/roost-api.md#dispatch-task).
