# How to mark what the person heard of a reply

A voice client reads a reply aloud, and the person cuts in halfway. A chat client streams a reply, and the person closes the window. Either way the model's record says it delivered the whole reply, so its next turn builds on words the person never received. `murmur.MarkDelivered` lets the client tell the capsule how much of the last reply actually reached the person. The capsule keeps the full reply in its record, and the model's next turn sees only what was heard, followed by `[interrupted by the person here]`.

The relevant manifest options are:

| Option | Controls |
|---|---|
| [lifecycle.conversation](../reference/manifest.md#lifecycle-conversation) | Whether tasks sharing a contextId continue one conversation |
| [lifecycle.task_acceptance](../reference/manifest.md#lifecycle-task-acceptance) | Whether and how many A2A tasks the capsule accepts |
| [context.record](../reference/manifest.md#context-record) | Whether the capsule keeps the conversation record a mark is written to |

---

## Step 1 — write the manifest

Create a `murmur.yaml` file. Declare `lifecycle.conversation: threaded`, so the next message in a context continues the conversation the mark applies to, and `task_acceptance: queue`, so the capsule keeps answering after each task:

```yaml
name: voice-agent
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

inference:
  transport: http
  model: {{ v.model_anthropic }}
  driver:
    artifact: murmur/driver-anthropic

lifecycle:
  conversation: threaded
  task_acceptance: queue
  after_task: sleep
```

A mark is written to the [conversation record](../reference/workdir.md#the-conversation-record). Leave `context.record` unset: a capsule with `context.record: off`, or with `inference.transport: process`, refuses every mark with `-31007`.

---

## Step 2 — install dependencies

```bash
mur install
```

--8<-- "includes/mur-pull-info.md"

---

## Step 3 — run the capsule and send a message

Start the capsule:

```
mur run
murmur: url localhost:52222
session: ses_019ed2af53da75c2aefee84ee10c34af
```

Send a message in a context of your own, `ctx_kitchen` here:

```bash
curl -s -X POST http://localhost:52222/ \
  -H "Content-Type: application/json" \
  -H "A2A-Version: 1.0" \
  -d '{
    "jsonrpc": "2.0",
    "id": 1,
    "method": "SendMessage",
    "params": {
      "message": {
        "messageId": "m-1",
        "role": "ROLE_USER",
        "contextId": "ctx_kitchen",
        "parts": [{"text": "How do I turn off location sharing?"}]
      }
    }
  }'
```

The answer is the completed task. Save its `result.task.id`; the reply text is in its `response` artifact.

A client that streams the reply with `SendStreamingMessage` can stop it the moment the person cuts in by calling `CancelTask` on the task. The capsule keeps the text the model had streamed until then, and that text is what you mark against.

---

## Step 4 — mark what the person heard

Call `murmur.MarkDelivered` with the context, the task, and the words the person received:

```bash
curl -s -X POST http://localhost:52222/ \
  -H "Content-Type: application/json" \
  -H "A2A-Version: 1.0" \
  -d '{
    "jsonrpc": "2.0",
    "id": 2,
    "method": "murmur.MarkDelivered",
    "params": {
      "contextId": "ctx_kitchen",
      "taskId": "<your_task_id>",
      "delivered": "First open Settings."
    }
  }'
```

```json
{"jsonrpc":"2.0","id":2,"result":{"contextId":"ctx_kitchen","delivered":"First open Settings.","marked":true,"messageId":"msg_019ed5212a3c7d81b0f2c4e6a8d0b2c4","taskId":"tsk_019ed5211c827f63a8fe4be623277c55"}}
```

`delivered` must be the start of the reply. Whitespace does not have to match: a speech engine's text with different spacing or line breaks is accepted. Send `""` when the person heard none of it.

Mark before the context's next message. Once a newer message follows the reply, the mark is refused with `-31005`, and a reply a later reply followed is refused with `-31004`. Sending the same mark again answers `"marked": false` and changes nothing; a different one is refused with `-31006`. [Agent Card: `murmur.MarkDelivered`](../reference/agent-card.md#mark-delivered) lists every refusal.

---

## Step 5 — check what the next turn sees

Read the record:

```bash
mur conversation show ctx_kitchen --json
```

The marked reply reads as delivered, with the full reply kept beside it:

```json
{
  "role": "assistant",
  "id": "msg_019ed5212a3c7d81b0f2c4e6a8d0b2c4",
  "content": [{"type": "text", "text": "First open Settings."}],
  "interrupted": true,
  "undelivered": "First open Settings. Then choose Privacy, and turn off Location Sharing."
}
```

Send the next message in `ctx_kitchen`. The model receives the reply as `First open Settings.`, a blank line, and `[interrupted by the person here]`, so it can pick up from where the person stopped listening.

---

## Summary

| Feature / setting | How it works |
|---|---|
| `murmur.MarkDelivered` | Marks a completed or cancelled task's reply as heard up to `delivered` |
| `delivered` | The start of the reply, compared with whitespace normalized. `""` means nothing was heard |
| The record | Gains one [delivery line](../reference/workdir.md#delivery-lines); the reply's own line is kept as it was |
| `mur conversation show --json` | Shows the reply as `delivered`, with `interrupted: true` and the full reply in `undelivered` |
| The next model turn | Receives the delivered text followed by `[interrupted by the person here]` |
| A repeated mark | Answers `"marked": false` and writes nothing |
