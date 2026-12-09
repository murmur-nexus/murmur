# Driver fixture source

These fixture WASM files are built from the `murmur-artifacts` repository and copied here manually.

Both copies are listed frozen in `crates/capsule-runtime/wit/components.list`, so
`scripts/rebuild-components.sh` skips them. Its `--check` reports a `murmur:*` interface either one
carries that `crates/capsule-runtime/wit/guest` no longer declares; that is the sign a WIT bump
needs the build and copy below.

## Build in `murmur-artifacts`

```bash
cd ~/murmur-artifacts
cargo build --workspace --target wasm32-wasip2 --release
```

## Current build

Both wasm files are built against WIT level 3 — `murmur:tool/run@0.2.0` and
`murmur:stream/events@0.1.0` — from murmur-artifacts
`66504109fd5f19635eb57355bf4111634838f858` (`origin/main` at "chore: bump to v0.22.0", the same
source the level-2 build used), in a detached worktree. The openai driver carries changes 1–3
below and nothing else; the anthropic driver carries changes 1–4 and nothing else:

1. Its vendored `wit/guest` replaced with this repository's `crates/capsule-runtime/wit/guest`
   (which drops `wit/guest/deps/murmur-text/` and adds `wit/guest/deps/murmur-stream/`).
2. Every `murmur::text::chunks::` path in the two drivers changed to `murmur::stream::events::`,
   because murmur-artifacts at that commit still imports the retired `murmur:text`.
3. `attachments: Vec::new()` added to the one `ToolResult` each driver builds, the field
   `tool-result` gained at level 3.
4. Anthropic only: a refused turn reports what the provider said. The error reads
   `Anthropic response refused (stop_reason: refusal, category: <category>): <explanation>`,
   built from `stop_details.category` (else `none given`) and `stop_details.explanation` (else
   `the provider gave no explanation`), each folded to one line. The buffered path reads the
   body's top-level `stop_details`; the stream path reads `/delta/stop_details` (falling back to
   `/stop_details`) on the `message_delta` that carried the stop reason. No other field of
   `stop_details` is read. The upstream change is murmur-artifacts card
   `f2859308-8b58-4b6f-b71e-82d4580c212f`; its unit tests are not in the wasm and are not shown.

```diff
diff --git a/drivers/murmur-driver-anthropic/src/lib.rs b/drivers/murmur-driver-anthropic/src/lib.rs
index aab2b61..cde71d9 100644
--- a/drivers/murmur-driver-anthropic/src/lib.rs
+++ b/drivers/murmur-driver-anthropic/src/lib.rs
@@ -1143,6 +1143,7 @@ mod wasm_driver {
                 data_path: None,
                 truncated: false,
                 metadata: vec![],
+                attachments: Vec::new(),
             }
         }
     }
@@ -1255,8 +1256,8 @@ mod wasm_driver {
                     done = process_anthropic_sse_bytes(
                         &line_buf,
                         &mut state,
-                        &mut |chunk| murmur::text::chunks::emit_chunk(chunk),
-                        &mut |chunk| murmur::text::chunks::emit_thinking_chunk(chunk),
+                        &mut |chunk| murmur::stream::events::emit_chunk(chunk),
+                        &mut |chunk| murmur::stream::events::emit_thinking_chunk(chunk),
                     );
                     line_buf.clear();
                     if done {
@@ -1279,8 +1280,8 @@ mod wasm_driver {
                             done = process_anthropic_sse_bytes(
                                 &line_buf,
                                 &mut state,
-                                &mut |chunk| murmur::text::chunks::emit_chunk(chunk),
-                                &mut |chunk| murmur::text::chunks::emit_thinking_chunk(chunk),
+                                &mut |chunk| murmur::stream::events::emit_chunk(chunk),
+                                &mut |chunk| murmur::stream::events::emit_thinking_chunk(chunk),
                             );
                             line_buf.clear();
                             if done {
diff --git a/drivers/murmur-driver-openai/src/lib.rs b/drivers/murmur-driver-openai/src/lib.rs
index a770fcd..1c7d366 100644
--- a/drivers/murmur-driver-openai/src/lib.rs
+++ b/drivers/murmur-driver-openai/src/lib.rs
@@ -1780,6 +1780,7 @@ mod wasm_driver {
                 data_path: None,
                 truncated: false,
                 metadata,
+                attachments: Vec::new(),
             }
         }
     }
@@ -1928,8 +1929,8 @@ mod wasm_driver {
                 let line = String::from_utf8_lossy(&line_buf);
                 let line = line.trim_end_matches('\r');
                 {
-                    let mut emit_t = |t: &str| { murmur::text::chunks::emit_chunk(t); text_acc.push_str(t); };
-                    let mut emit_think = |t: &str| { murmur::text::chunks::emit_thinking_chunk(t); thinking_acc.push_str(t); };
+                    let mut emit_t = |t: &str| { murmur::stream::events::emit_chunk(t); text_acc.push_str(t); };
+                    let mut emit_think = |t: &str| { murmur::stream::events::emit_thinking_chunk(t); thinking_acc.push_str(t); };
                     done = process_openai_sse_line(
                         line,
                         &mut tool_states,
@@ -1961,8 +1962,8 @@ mod wasm_driver {
                         let line = String::from_utf8_lossy(&line_buf);
                         let line = line.trim_end_matches('\r');
                         {
-                            let mut emit_t = |t: &str| { murmur::text::chunks::emit_chunk(t); text_acc.push_str(t); };
-                            let mut emit_think = |t: &str| { murmur::text::chunks::emit_thinking_chunk(t); thinking_acc.push_str(t); };
+                            let mut emit_t = |t: &str| { murmur::stream::events::emit_chunk(t); text_acc.push_str(t); };
+                            let mut emit_think = |t: &str| { murmur::stream::events::emit_thinking_chunk(t); thinking_acc.push_str(t); };
                             done = process_openai_sse_line(
                                 line,
                                 &mut tool_states,
@@ -1987,8 +1988,8 @@ mod wasm_driver {
         drop(stream);
         let _ = wasip2::http::types::IncomingBody::finish(incoming_body);
         {
-            let mut emit_t = |t: &str| { murmur::text::chunks::emit_chunk(t); text_acc.push_str(t); };
-            let mut emit_think = |t: &str| { murmur::text::chunks::emit_thinking_chunk(t); thinking_acc.push_str(t); };
+            let mut emit_t = |t: &str| { murmur::stream::events::emit_chunk(t); text_acc.push_str(t); };
+            let mut emit_think = |t: &str| { murmur::stream::events::emit_thinking_chunk(t); thinking_acc.push_str(t); };
             thinking.flush(&mut emit_t, &mut emit_think);
         }
         assemble_openai_streaming_response(&text_acc, &thinking_acc, tool_states, stop_reason, usage)
@@ -2019,8 +2020,8 @@ mod wasm_driver {
                 let line = String::from_utf8_lossy(&line_buf);
                 let line = line.trim_end_matches('\r');
                 {
-                    let mut emit_t = |t: &str| { murmur::text::chunks::emit_chunk(t); text_acc.push_str(t); };
-                    let mut emit_think = |t: &str| { murmur::text::chunks::emit_thinking_chunk(t); thinking_acc.push_str(t); };
+                    let mut emit_t = |t: &str| { murmur::stream::events::emit_chunk(t); text_acc.push_str(t); };
+                    let mut emit_think = |t: &str| { murmur::stream::events::emit_thinking_chunk(t); thinking_acc.push_str(t); };
                     done = process_responses_sse_line(
                         line,
                         &mut tool_states,
@@ -2055,8 +2056,8 @@ mod wasm_driver {
                         let line = String::from_utf8_lossy(&line_buf);
                         let line = line.trim_end_matches('\r');
                         {
-                            let mut emit_t = |t: &str| { murmur::text::chunks::emit_chunk(t); text_acc.push_str(t); };
-                            let mut emit_think = |t: &str| { murmur::text::chunks::emit_thinking_chunk(t); thinking_acc.push_str(t); };
+                            let mut emit_t = |t: &str| { murmur::stream::events::emit_chunk(t); text_acc.push_str(t); };
+                            let mut emit_think = |t: &str| { murmur::stream::events::emit_thinking_chunk(t); thinking_acc.push_str(t); };
                             done = process_responses_sse_line(
                                 line,
                                 &mut tool_states,
```

Change 4, applied after changes 1–3:

```diff
--- a/drivers/murmur-driver-anthropic/src/lib.rs
+++ b/drivers/murmur-driver-anthropic/src/lib.rs
@@ -576,6 +576,10 @@
 /// A Messages API `stop_reason: "refusal"`, on either path. It carries no `driver: ` prefix: the
 /// provider declined the turn, and the driver read that correctly.
 const REFUSED: &str = "Anthropic response refused";
+/// The category a refusal reads when `stop_details` names none.
+const REFUSAL_NO_CATEGORY: &str = "none given";
+/// The explanation a refusal reads when `stop_details` gives none.
+const REFUSAL_NO_EXPLANATION: &str = "the provider gave no explanation";
 const NO_STOP_REASON: &str = "driver: Anthropic response has no stop_reason";
 const STREAM_NO_STOP_REASON: &str = "driver: Anthropic stream ended with no stop_reason";
 /// A body that holds lines but not one SSE `event:` line, such as a Chat Completions stream.
@@ -602,6 +606,29 @@
     format!("Anthropic error: {}: {}", part("type"), part("message"))
 }
 
+/// `stop_details.<key>` as one line: every run of whitespace or control characters becomes one
+/// space, and the ends are trimmed. `None` when it is absent, not a string, or empty after that.
+fn refusal_detail(stop_details: Option<&Value>, key: &str) -> Option<String> {
+    let text = stop_details?.get(key)?.as_str()?;
+    let line = text
+        .split(|c: char| c.is_whitespace() || c.is_control())
+        .filter(|word| !word.is_empty())
+        .collect::<Vec<_>>()
+        .join(" ");
+    (!line.is_empty()).then_some(line)
+}
+
+/// The error a refused turn reports: the provider's stop reason, its refusal category and its
+/// explanation. Only `category` and `explanation` are read from `stop_details`; its other fields
+/// (a fallback credit token, a recommended model) and the refused turn's content never reach it.
+fn refusal_message(stop_details: Option<&Value>) -> String {
+    let category = refusal_detail(stop_details, "category")
+        .unwrap_or_else(|| REFUSAL_NO_CATEGORY.to_string());
+    let explanation = refusal_detail(stop_details, "explanation")
+        .unwrap_or_else(|| REFUSAL_NO_EXPLANATION.to_string());
+    format!("{REFUSED} (stop_reason: refusal, category: {category}): {explanation}")
+}
+
 fn map_anthropic_stop_reason(anthropic_stop: &str) -> Result<&'static str, String> {
     match anthropic_stop {
         "end_turn" | "stop_sequence" => Ok("end_turn"),
@@ -626,7 +653,7 @@
         .and_then(Value::as_str)
         .ok_or_else(|| NO_STOP_REASON.to_string())?;
     if anthropic_stop == "refusal" {
-        return Ok(error_payload(REFUSED));
+        return Ok(error_payload(&refusal_message(response.get("stop_details"))));
     }
     let stop_reason = map_anthropic_stop_reason(anthropic_stop)?;
 
@@ -733,6 +760,8 @@
 struct AnthropicSseState {
     blocks: Vec<Option<AnthropicBlock>>,
     stop_reason: Option<String>,
+    /// The `stop_details` of the `message_delta` that set `stop_reason`.
+    stop_details: Option<Value>,
     usage: UsageTokens,
     current_event: String,
     current_data: String,
@@ -750,6 +779,7 @@
         Self {
             blocks: Vec::new(),
             stop_reason: None,
+            stop_details: None,
             usage: UsageTokens::default(),
             current_event: String::new(),
             current_data: String::new(),
@@ -960,6 +990,11 @@
             if let Some(reason) = val.pointer("/delta/stop_reason").and_then(Value::as_str) {
                 if !reason.is_empty() {
                     state.stop_reason = Some(reason.to_string());
+                    state.stop_details = val
+                        .pointer("/delta/stop_details")
+                        .filter(|details| !details.is_null())
+                        .or_else(|| val.get("stop_details"))
+                        .cloned();
                 }
             }
             // Cumulative counts for the completion so far; the last one dispatched wins.
@@ -1012,7 +1047,7 @@
         .as_deref()
         .ok_or_else(|| STREAM_NO_STOP_REASON.to_string())?;
     if anthropic_stop == "refusal" {
-        return Ok(error_payload(REFUSED));
+        return Ok(error_payload(&refusal_message(state.stop_details.as_ref())));
     }
     let stop_reason = map_anthropic_stop_reason(anthropic_stop)?;
     let stopped_at_cap = anthropic_stop == "max_tokens";
```

```bash
cargo build --target wasm32-wasip2 --release -p murmur-driver-anthropic -p murmur-driver-openai
```

| File | sha256 before | sha256 now |
|---|---|---|
| `anthropic/driver/murmur-driver-anthropic.wasm` | `8ecab9e24acfc019c0d3a473fcd68a8a9f5ea7d4dc932e11158e67b565814306` (changes 1–3) | `5d7ae28be867c81d62b8a9c6818dea07e92677d4850304bd8524b9f7864455a5` |
| `openai/driver/murmur-driver-openai.wasm` | `23961e18ed470fda97b71fc0b3682bdbeb4d0b2521ee2a563dbbfc6eb3280167` | `dbe00a6346fcad101d45528241241282c5d1cc99cc6541b3bb616606e340c64b` |

The anthropic file before change 4 (`8ecab9e2…`) was built with changes 1–3 and rebuilds
byte-for-byte from them. The level-2 files were built from the same commit with changes 1 and 2
only (anthropic `969af54a…`); the anthropic driver before them from murmur-artifacts
`e0f2f62696fb9124a6002e0f6f69807e88f2b224`.

## Copy outputs into this fixture

```bash
cp ~/murmur-artifacts/target/wasm32-wasip2/release/murmur_driver_anthropic.wasm \
  ../anthropic/driver/murmur-driver-anthropic.wasm

cp ~/murmur-artifacts/target/wasm32-wasip2/release/murmur_driver_openai.wasm \
  ../openai/driver/murmur-driver-openai.wasm
```
