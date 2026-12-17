//! `murmur.MarkDelivered`: a client says how much of a task's reply the person actually received.
//!
//! A mark is one appended record line, never an edit of the reply's own line. Every reader of the
//! record folds it into the message it names through [`crate::conversation::record_messages`], and
//! the driver receives the folded message with [`INTERRUPTED_MARKER`] after the delivered text
//! (see `strip_message_identity` in [`crate::agent`]).
//!
//! The reply a mark is measured against is held in memory, never on disk: the agent loop notes
//! each finished task's last assistant message as a [`TaskReply`], and the task registry keeps it
//! beside the task's ending. A session whose clients never mark writes nothing it would not
//! otherwise write.

use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::{
    a2a::{MurmurError, TaskRegistry, TaskState},
    identity::TaskCaller,
    workdir_fs::WorkdirRoot,
};

/// The `type` of a delivery line in `conversation.jsonl`.
pub(crate) const DELIVERY_LINE_TYPE: &str = "murmur.delivery";

/// What the driver receives after the delivered text of a marked assistant message, in place of
/// everything the person did not hear.
pub(crate) const INTERRUPTED_MARKER: &str = "[interrupted by the person here]";

/// Message field set to `true` on an assistant message a delivery line folded. Never sent to a
/// driver.
pub(crate) const MESSAGE_INTERRUPTED_KEY: &str = "interrupted";

/// Message field holding the whole reply a delivery line folded away: for a cancelled turn, all
/// the text its driver streamed. Never sent to a driver.
pub(crate) const MESSAGE_UNDELIVERED_KEY: &str = "undelivered";

/// One delivery line: a non-message line, so every reader that does not fold skips it as it skips
/// the header. Field order is serialization order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DeliveryLine {
    /// Always [`DELIVERY_LINE_TYPE`].
    #[serde(rename = "type")]
    pub(crate) kind: String,
    /// The `msg_` id of the assistant message this line folds.
    pub(crate) message_id: String,
    /// The task that produced that message.
    pub(crate) task_id: String,
    /// What the person heard: a byte prefix of `undelivered`, possibly empty.
    pub(crate) delivered: String,
    /// The whole reply text the mark was measured against.
    pub(crate) undelivered: String,
    /// When the mark was written, in milliseconds since the epoch.
    pub(crate) at_ms: u64,
}

/// `line` as a delivery line, or `None` when it is not one. A line carrying a `role` is a message
/// whatever else it holds.
pub(crate) fn parse_delivery_line(line: &str) -> Option<DeliveryLine> {
    let value: Value = serde_json::from_str(line).ok()?;
    if value.get("role").is_some() {
        return None;
    }
    let parsed: DeliveryLine = serde_json::from_value(value).ok()?;
    (parsed.kind == DELIVERY_LINE_TYPE).then_some(parsed)
}

/// `message` as every reader of the record presents it once `line` names it: `content` is one
/// text block holding the delivered text, `interrupted` is `true` and `undelivered` carries the
/// whole reply. Every other key is kept.
pub(crate) fn fold(message: &mut Value, line: &DeliveryLine) {
    if let Some(fields) = message.as_object_mut() {
        fields.insert(
            "content".to_string(),
            json!([{"type": "text", "text": line.delivered}]),
        );
        fields.insert(MESSAGE_INTERRUPTED_KEY.to_string(), Value::Bool(true));
        fields.insert(
            MESSAGE_UNDELIVERED_KEY.to_string(),
            Value::String(line.undelivered.clone()),
        );
    }
}

/// Whether `message` is one a delivery line folded.
pub(crate) fn is_interrupted(message: &serde_json::Map<String, Value>) -> bool {
    message.get(MESSAGE_INTERRUPTED_KEY) == Some(&Value::Bool(true))
}

/// The text a driver receives for an interrupted message whose delivered text is `delivered`.
pub(crate) fn interrupted_wire_text(delivered: &str) -> String {
    if delivered.is_empty() {
        INTERRUPTED_MARKER.to_string()
    } else {
        format!("{delivered}\n\n{INTERRUPTED_MARKER}")
    }
}

/// A message's reply text: its `text` blocks joined with `"\n"`. Thinking, tool and image blocks
/// are not part of it; a string `content` is the text itself.
pub(crate) fn reply_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(blocks)) => crate::agent::extract_text_content(blocks),
        _ => String::new(),
    }
}

/// `text` with every maximal run of Unicode whitespace made one ASCII space, and both ends
/// trimmed.
pub(crate) fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The shortest prefix of `reply` whose [`normalize`]d form equals `normalize(delivered)`, or
/// `None` when `normalize(delivered)` is not a character prefix of `normalize(reply)`.
///
/// The result is always a byte prefix of `reply` on a character boundary, so a mark can shorten a
/// reply and never put words in it. A `delivered` that normalizes to nothing gives `""`.
pub(crate) fn delivered_prefix<'r>(reply: &'r str, delivered: &str) -> Option<&'r str> {
    let wanted = normalize(delivered);
    if wanted.is_empty() {
        return Some("");
    }
    // `built` is `normalize(reply[..end])` for the prefix read so far, whose last character is
    // never whitespace, so it grows only by whole non-whitespace characters.
    let mut built = String::with_capacity(wanted.len());
    let mut space_pending = false;
    for (index, ch) in reply.char_indices() {
        if ch.is_whitespace() {
            space_pending = !built.is_empty();
            continue;
        }
        if space_pending {
            built.push(' ');
            space_pending = false;
        }
        built.push(ch);
        if built == wanted {
            return Some(&reply[..index + ch.len_utf8()]);
        }
        if !wanted.starts_with(&built) {
            return None;
        }
    }
    None
}

/// What the agent loop knows about a finished task's last assistant message, kept by the task
/// registry beside the task's ending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TaskReply {
    /// The record id of the task's last assistant message: the completed turn's reply, or the
    /// placeholder a cancelled turn leaves.
    pub(crate) message_id: String,
    /// `Some` exactly when that message is a cancelled turn's placeholder: the text the driver
    /// had streamed in the dispatch the cancel stopped, `""` when the cancel landed at a turn
    /// boundary or in the tools phase. The placeholder's own text is not the reply.
    pub(crate) streamed: Option<String>,
}

/// Everything the door's `murmur.MarkDelivered` handler needs beyond the task registry, and the
/// contexts a mark has been written for, which the agent loop reads before its next request in
/// each.
pub(crate) struct DeliveryDoor {
    /// The record store's root, `None` exactly when the session keeps no conversation record.
    pub(crate) record_root: Option<PathBuf>,
    /// The capsule a new record's header names; the agent loop's `record_owner`.
    pub(crate) record_owner: Option<String>,
    /// The session's records directory: where record failures are reported, and whose session
    /// seals the record at teardown.
    pub(crate) records_root: WorkdirRoot,
    /// The session's concurrent trace appender. `None` writes no `delivery_marked` line.
    pub(crate) trace: Option<Arc<crate::trace::ResourceTraceAppender>>,
    /// Contexts marked since the agent loop last looked.
    marked: Mutex<HashSet<String>>,
}

/// A mark the door accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Marked {
    pub(crate) message_id: String,
    /// The stored delivered text: the new mark's, or the identical existing mark's.
    pub(crate) delivered: String,
    /// `false` when an identical mark already existed and nothing was written.
    pub(crate) written: bool,
}

/// Why a mark was not written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MarkRefusal {
    /// A refusal the door answers with `error`, its `message`, and the reply's `message_id` when
    /// the refusal got as far as finding it.
    Refused {
        error: MurmurError,
        message: String,
        message_id: Option<String>,
    },
    /// The record could not be read or the line could not be appended.
    Unwritable(String),
}

impl MarkRefusal {
    fn refused(error: MurmurError, message: impl Into<String>, message_id: Option<&str>) -> Self {
        Self::Refused {
            error,
            message: message.into(),
            message_id: message_id.map(str::to_string),
        }
    }
}

impl DeliveryDoor {
    pub(crate) fn new(
        record_root: Option<PathBuf>,
        record_owner: Option<String>,
        records_root: WorkdirRoot,
        trace: Option<Arc<crate::trace::ResourceTraceAppender>>,
    ) -> Self {
        Self {
            record_root,
            record_owner,
            records_root,
            trace,
            marked: Mutex::new(HashSet::new()),
        }
    }

    /// Whether `context_id` has been marked since the last call, clearing it. The agent loop drops
    /// its held driver continuation for a context this answers `true` for, so the provider-side
    /// copy of the full reply is never reused.
    pub(crate) fn take_marked(&self, context_id: Option<&str>) -> bool {
        let Some(context_id) = context_id else {
            return false;
        };
        self.marked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(context_id)
    }

    /// Mark `task_id`'s reply in `context_id` as delivered up to `delivered`.
    ///
    /// The caller holds the registry lock for the whole call, so no task can be accepted into the
    /// context between the checks and the append, and has already checked that the task exists in
    /// `context_id` and that its caller may see it. The checks run in the order the door
    /// extension documents its errors; every refusal leaves the record as it was.
    pub(crate) fn mark(
        &self,
        reg: &TaskRegistry,
        task_id: &str,
        context_id: &str,
        delivered: &str,
        caller: &TaskCaller,
    ) -> Result<Marked, MarkRefusal> {
        let not_recorded = || {
            MarkRefusal::refused(
                MurmurError::ConversationNotRecorded,
                "this session keeps no conversation record for the context",
                None,
            )
        };
        let root = self.record_root.as_deref().ok_or_else(not_recorded)?;
        // Checked before `open`, which reports a refused id into the records directory: a
        // refusal writes nothing.
        if crate::state_store::validate_store_name(context_id).is_err() {
            return Err(not_recorded());
        }
        let mut record = crate::conversation::ConversationRecord::open(
            root,
            context_id,
            &self.records_root,
            self.record_owner.as_deref(),
        )
        .ok_or_else(not_recorded)?;

        let not_last = |message: &str, message_id: Option<&str>| {
            MarkRefusal::refused(MurmurError::NotTheLastReply, message, message_id)
        };
        if !matches!(
            reg.task_state(task_id),
            Some(TaskState::Completed | TaskState::Canceled)
        ) {
            return Err(not_last(
                "the task has not completed or been canceled",
                None,
            ));
        }
        let Some(reply) = reg.reply(task_id) else {
            return Err(not_last("the task left no reply", None));
        };
        let message_id = reply.message_id.as_str();

        let raw = record.raw().map_err(MarkRefusal::Unwritable)?;
        let mut found: Option<Value> = None;
        let mut later_roles: Vec<String> = Vec::new();
        let mut existing: Option<DeliveryLine> = None;
        for line in raw.lines() {
            if let Some(message) = crate::conversation::parse_message_line(line) {
                if found.is_some() {
                    later_roles.push(
                        message
                            .get("role")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string(),
                    );
                } else if crate::agent::message_id(&message) == Some(message_id) {
                    found = Some(message);
                }
            } else if let Some(delivery) = parse_delivery_line(line) {
                if found.is_some() && existing.is_none() && delivery.message_id == message_id {
                    existing = Some(delivery);
                }
            }
        }
        let Some(message) = found else {
            return Err(not_last(
                "the conversation record no longer holds the task's reply",
                Some(message_id),
            ));
        };
        if later_roles.iter().any(|role| role == "assistant") {
            return Err(not_last(
                "a later assistant message follows the task's reply",
                Some(message_id),
            ));
        }
        if !later_roles.is_empty() {
            return Err(MarkRefusal::refused(
                MurmurError::ReplyHasNewerMessage,
                "a newer message follows the task's reply",
                Some(message_id),
            ));
        }
        if reg.context_has_live_task(context_id) {
            return Err(MarkRefusal::refused(
                MurmurError::ReplyHasNewerMessage,
                "a task in this context is queued, working or waiting for input",
                Some(message_id),
            ));
        }

        if let Some(existing) = existing {
            if normalize(&existing.delivered) == normalize(delivered) {
                return Ok(Marked {
                    message_id: message_id.to_string(),
                    delivered: existing.delivered,
                    written: false,
                });
            }
            return Err(MarkRefusal::refused(
                MurmurError::ReplyAlreadyMarked,
                "the reply already carries a different mark",
                Some(message_id),
            ));
        }

        // A completed reply is read back from the record, which is masked. The streamed text is
        // masked too: the client's frames were, and a cut through a credential would otherwise
        // write a part of it that line masking no longer matches.
        let reply_text = match &reply.streamed {
            Some(streamed) => crate::secret_mask::mask_text(streamed).into_owned(),
            None => reply_text(&message),
        };
        let Some(stored) = delivered_prefix(&reply_text, delivered) else {
            return Err(MarkRefusal::refused(
                MurmurError::DeliveredNotAPrefix,
                "delivered is not a prefix of the reply",
                Some(message_id),
            ));
        };
        let line = DeliveryLine {
            kind: DELIVERY_LINE_TYPE.to_string(),
            message_id: message_id.to_string(),
            task_id: task_id.to_string(),
            delivered: stored.to_string(),
            undelivered: reply_text.clone(),
            at_ms: crate::retention::now_ms(),
        };
        record
            .append_delivery(&line)
            .map_err(MarkRefusal::Unwritable)?;
        self.marked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(context_id.to_string());
        if let Some(trace) = &self.trace {
            trace.write_delivery_marked(&crate::trace::DeliveryMark {
                task_id,
                context_id,
                message_id,
                delivered: &line.delivered,
                reply: &reply_text,
                turn_canceled: reply.streamed.is_some(),
                caller,
            });
        }
        Ok(Marked {
            message_id: line.message_id,
            delivered: line.delivered,
            written: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every case's stored text is a byte prefix of the reply, and the one the prefix rule names.
    #[test]
    fn delivered_prefix_is_the_shortest_matching_byte_prefix_of_the_reply() {
        let reply = "First open  settings.\nThen pick Privacy. Then turn it off.";
        let cases: &[(&str, &str, &str, Option<&str>)] = &[
            (
                "whitespace runs",
                reply,
                "First  open\nsettings.",
                Some("First open  settings."),
            ),
            (
                "leading and trailing space",
                reply,
                "  First open settings.\t ",
                Some("First open  settings."),
            ),
            (
                "mid-word cut",
                reply,
                "First open set",
                Some("First open  set"),
            ),
            ("empty", reply, "", Some("")),
            ("whitespace only", reply, " \n ", Some("")),
            ("whole reply", reply, reply, Some(reply)),
            (
                "multi-byte at the cut",
                "Café au lait",
                "Café",
                Some("Café"),
            ),
            (
                "multi-byte mid-character text",
                "naïve plan",
                "naï",
                Some("naï"),
            ),
            ("non-prefix", reply, "First close settings.", None),
            ("longer than the reply", "short", "short and more", None),
            ("space where the reply has none", "abc", "a bc", None),
            (
                "leading whitespace in the reply",
                "  \n Hello there",
                "Hello",
                Some("  \n Hello"),
            ),
        ];
        for (name, reply, delivered, expected) in cases {
            let stored = delivered_prefix(reply, delivered);
            assert_eq!(stored, *expected, "{name}");
            if let Some(stored) = stored {
                assert!(reply.as_bytes().starts_with(stored.as_bytes()), "{name}");
            }
        }
    }

    /// A cancelled turn's streamed text is measured as the client's masked frames read it, so no
    /// part of a credential reaches the record.
    #[test]
    fn a_cancelled_turn_is_marked_against_its_streamed_text_masked() {
        let secret = crate::secret_mask::registered_test_value("mark");
        let streamed = format!("The key is {secret} for now");
        let heard = crate::secret_mask::mask_text(&format!("The key is {secret}")).into_owned();

        let home = tempfile::tempdir().unwrap();
        let records_root = WorkdirRoot::open(home.path()).unwrap();
        let root = home.path().join("conversations");
        let message_id = "msg_00000000000000000000000000000001";
        let mut record = crate::conversation::ConversationRecord::open(
            &root,
            "ctx_1",
            &records_root,
            Some("capsule"),
        )
        .unwrap();
        record.append(&[json!({"id": message_id, "role": "assistant", "content": []})]);

        let mut reg = TaskRegistry::new(1, murmur_artifact::TaskAcceptance::Queue);
        reg.enqueue("tsk_1", "ctx_1");
        reg.start_task(
            "tsk_1".to_string(),
            "ctx_1".to_string(),
            crate::lanes::TaskLane::User,
        );
        reg.finish_task(TaskState::Canceled);
        reg.record_reply(
            "tsk_1",
            TaskReply {
                message_id: message_id.to_string(),
                streamed: Some(streamed),
            },
        );
        let door = DeliveryDoor::new(Some(root), Some("capsule".to_string()), records_root, None);

        assert!(matches!(
            door.mark(
                &reg,
                "tsk_1",
                "ctx_1",
                &format!("The key is {}", &secret[..8]),
                &TaskCaller::Public
            ),
            Err(MarkRefusal::Refused {
                error: MurmurError::DeliveredNotAPrefix,
                ..
            })
        ));
        let marked = door
            .mark(&reg, "tsk_1", "ctx_1", &heard, &TaskCaller::Public)
            .unwrap();
        assert_eq!(marked.delivered, heard);
        let raw = record.raw().unwrap();
        assert!(!raw.contains(&secret[..8]), "{raw}");
    }
}
