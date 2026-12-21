use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use clap::Subcommand;
use serde::Deserialize;

use capsule_runtime::formation_launch::formation_member_roots;
use capsule_runtime::running::{self, RecordScan};
use capsule_runtime::{formation::FORMATION_ID_PREFIX, FormationId};
use capsule_runtime::{EntryKind, RunningRecord, WorkdirError, WorkdirRoot};

use crate::error::{
    path_refused_hint, CliError, RefusedPlace, E_IO_001, E_IO_003, E_RUN_024, E_RUN_050,
};
use crate::formation_trace::{
    fold_member_call, fold_member_call_busy, fold_member_call_start, formation_rows,
    no_answer_below_note, search_formation, sender_kind_counts, CallEnding, FormationCall,
    FormationRow, FormationSearch, FormationTask, MemberCallBusyLine, MemberCallLine,
    MemberCallRecord, MemberCallStartLine, MemberRequestLine, ReceivedCallerFields, ReceivedFrom,
    RecordedMember,
};
use crate::live_address::records_unreadable;
use crate::session_address::{self, ses_entries, SessionQuery};

use super::trace_attach;

pub(crate) const E_TRC_001: &str = "E-TRC-001";
const E_TRC_002: &str = "E-TRC-002";
/// A session's record no longer matches its chain or seal.
pub(crate) const E_TRC_003: &str = "E-TRC-003";
/// A session's record is not covered by a seal: it ended without one, or lines were appended
/// after it or cut off.
pub(crate) const E_TRC_004: &str = "E-TRC-004";
/// A session's record cannot be checked: written before records were sealed, no public key, or
/// sealed by another key.
pub(crate) const E_TRC_005: &str = "E-TRC-005";
/// An attachment's input is refused: an empty or unprintable evaluator, an empty, unreadable,
/// non-UTF-8 or oversized value, or an event id the trace does not hold.
pub(crate) const E_TRC_006: &str = "E-TRC-006";
/// An attachment cannot be written beneath the records directory.
pub(crate) const E_TRC_007: &str = "E-TRC-007";
/// A bundle cannot be exported: the destination exists, a link or non-regular file is among the
/// record's files, or the destination cannot be written.
pub(crate) const E_TRC_008: &str = "E-TRC-008";
/// The path given to `mur trace verify --bundle` is not a usable bundle.
pub(crate) const E_TRC_009: &str = "E-TRC-009";

/// The `inference.stop_reason` value a provider reports for a turn it cut off at the output cap.
const MAX_TOKENS_STOP_REASON: &str = "max_tokens";

/// What a capped turn's rendered line ends on, so a fragment is visible without reading the raw
/// event. Names the manifest field that decided the cap.
const TRUNCATED_TURN_MARKER: &str = "  [truncated at inference.max_tokens]";

// ── CLI ───────────────────────────────────────────────────────────────────────

#[derive(Debug, Subcommand)]
pub(crate) enum TraceCommand {
    /// Show a human-readable summary of a single trace file
    Show {
        /// Session ID (full or last 4+ chars as suffix), or omit for the most recent session.
        /// A literal path is also accepted for backward compatibility.
        session: Option<String>,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
        /// Print the recorded body behind one hash and nothing else: `system`, `tools`,
        /// `response`, `message:<i>` (each needing --turn), or a sha256 — full, or a
        /// prefix of 8+ characters naming exactly one hash in the trace.
        #[arg(long, value_name = "SELECTOR")]
        body: Option<String>,
        /// The turn whose hashes `--body system|tools|response|message:<i>` names.
        #[arg(long, value_name = "N")]
        turn: Option<u32>,
    },
    /// Compare two trace sessions side-by-side.
    ///
    /// Each argument accepts: a full session ID (ses_<32hex>), the last 4+ characters
    /// of a session ID as a suffix, an ordinal shortcut (@1 = most recent, @2 = second
    /// most recent, …), or a literal file path for backward compatibility.
    /// The most common diff: `mur trace diff @2 @1`
    Diff {
        /// Before session: full ID, suffix (4+ chars), @N ordinal, or literal path.
        /// Omit both arguments to diff the two most recent sessions (@2 vs @1).
        before: Option<String>,
        /// After session: full ID, suffix (4+ chars), @N ordinal, or literal path.
        after: Option<String>,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
    },
    /// Show a turn-by-turn summary of what the agent did in a session
    Steps {
        /// Session ID (full or last 4+ chars as suffix), or omit for the most recent session.
        /// A literal path is also accepted for backward compatibility.
        session: Option<String>,
        /// Include a truncated summary of each tool's input
        #[arg(long)]
        verbose: bool,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
    },
    /// Aggregate statistics across trace sessions.
    ///
    /// Without arguments, all sessions in the workdir are included.
    /// Use --last or --since to narrow the set, or pass explicit session IDs,
    /// suffixes (4+ chars), or @N ordinals to select specific sessions.
    Report {
        /// Sessions to include: full IDs, suffixes (4+ chars), or @N ordinals.
        /// When given, --last and --since are not allowed.
        sessions: Vec<String>,
        /// Limit to the N most recently created sessions.
        #[arg(long)]
        last: Option<usize>,
        /// Limit to sessions created within a duration, e.g. 2h, 30m, 1d.
        #[arg(long)]
        since: Option<String>,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
    },
    /// List the sessions of a workdir root, newest first
    List {
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
        /// Print one JSON object, the stable interface documented under mur trace list
        #[arg(long)]
        json: bool,
    },
    /// Check that a session's records are unchanged since the host sealed them, with the host's
    /// public key alone
    ///
    /// Checks trace.jsonl, hooks/eval.jsonl, completion.json and the conversation record the
    /// session appended to; exits non-zero unless every one verifies. With --bundle, checks an
    /// exported bundle instead, and every file in it against its name and bundle.json.
    Verify {
        /// Session: @N, a full ses_ id, a suffix of one (4+ characters), a records directory, or
        /// a trace.jsonl path; omit for the most recent session
        session: Option<String>,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
        /// A bundle written by mur trace export, a directory or a .zip, to check instead of a
        /// session
        #[arg(long, value_name = "PATH", conflicts_with_all = ["session", "workdir"])]
        bundle: Option<PathBuf>,
        /// The record-seal public key to check against (default: ~/.murmur/keys/record-seal.pub)
        #[arg(long, value_name = "FILE")]
        public_key: Option<PathBuf>,
        /// Print one JSON object, the stable interface documented under mur trace verify
        #[arg(long)]
        json: bool,
    },
    /// Attach an outside party's judgment to a session's sealed record
    ///
    /// Verifies the record as `mur trace verify` does and refuses unless it verifies, then writes
    /// one new file, attachments/<id>.json in the records directory, naming the sealed head it
    /// judges. Nothing in the record or its seals changes. The attachment is not signed.
    #[command(group(
        clap::ArgGroup::new("attach_value")
            .args(["value", "value_file"])
            .required(true)
    ))]
    Attach {
        /// Session: @N, a full ses_ id, a suffix of one (4+ characters), a records directory, or
        /// a trace.jsonl path
        session: String,
        /// Who or what judged the record: a reviewer, a CI job, a model
        #[arg(long)]
        evaluator: String,
        /// The judgment, stored exactly as given and never parsed
        #[arg(long)]
        value: Option<String>,
        /// Read the judgment from FILE, or from standard input when FILE is -
        #[arg(long, value_name = "FILE")]
        value_file: Option<PathBuf>,
        /// An event of the trace the judgment points at; repeat for more
        #[arg(long = "event", value_name = "EVENT_ID")]
        event: Vec<String>,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
        /// The record-seal public key to check against (default: ~/.murmur/keys/record-seal.pub)
        #[arg(long, value_name = "FILE")]
        public_key: Option<PathBuf>,
        /// Print one JSON object, the stable interface documented under mur trace attach
        #[arg(long)]
        json: bool,
    },
    /// Pack one ended session's sealed record into a bundle: a directory, or a .zip when --out
    /// ends in .zip
    ///
    /// The bundle holds the record's streams and seals, its blobs, its attachments and the
    /// conversation record its trace seal names, plus bundle.json listing every file with its
    /// size and SHA-256. Check it anywhere with mur trace verify --bundle.
    Export {
        /// Session: @N, a full ses_ id, a suffix of one (4+ characters), a records directory, or
        /// a trace.jsonl path
        session: String,
        /// Where to write the bundle: a .zip file when the path ends in .zip, else a directory;
        /// must not exist (default: ./<session-id>.bundle.zip)
        #[arg(long, value_name = "PATH")]
        out: Option<PathBuf>,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
        /// Print one JSON object, the stable interface documented under mur trace export
        #[arg(long)]
        json: bool,
    },
    /// Remove an ended session: its records directory, its session directory and a stale running
    /// record
    Rm {
        /// Session: @N, a full ses_ id, or a suffix of one (4+ characters)
        session: String,
        /// The directory a run was given as --workdir, or <manifest-dir>/workdir, whose sessions'
        /// records are read from ~/.murmur/records (default: ./workdir)
        #[arg(long)]
        workdir: Option<PathBuf>,
        /// Print one JSON object, the stable interface documented under mur trace rm
        #[arg(long)]
        json: bool,
    },
    /// Remove every empty directory under ~/.murmur/records: one holding no session, no file and
    /// no link. A session's directory (`ses_…`) is never entered or removed, and no link is
    /// followed
    Sweep,
}

// ── Event model ───────────────────────────────────────────────────────────────

/// The identity every runtime-written line carries, read from the same line as the event
/// itself so the payload structs below stay payload-only. `mur trace steps` follows
/// `parent_id` to rebuild the session → task → turn tree; a trace written before these
/// fields existed carries none of them and renders flat.
#[derive(Debug, Default, Deserialize)]
struct EventIdentity {
    #[serde(default)]
    event_id: Option<String>,
    #[serde(default)]
    parent_id: Option<String>,
    /// The task a turn-level line belongs to. Used only as the fallback attribution when a
    /// line's `parent_id` names no event in this file.
    #[serde(default)]
    task_id: Option<String>,
}

/// One trace line: what this build understands of it, plus where it hangs in the tree.
struct TraceRecord {
    identity: EventIdentity,
    event: TraceEvent,
}

/// The part of `session_start.effective_grants` `mur trace show` reads.
#[derive(Debug, Default, Clone, Deserialize)]
struct TraceGrants {
    #[serde(default)]
    unconfined: Option<TraceUnconfined>,
    #[serde(default)]
    inference: Option<TraceInference>,
}

/// `effective_grants.inference`: the primary's effort and thinking, and the keys `roster.yaml`
/// set.
#[derive(Debug, Default, Clone, Deserialize)]
struct TraceInference {
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    thinking: Option<String>,
    #[serde(default)]
    from_roster: Vec<String>,
}

impl TraceInference {
    /// The line `mur trace show` prints under `model:`, or `None` when the roster set no key.
    fn roster_line(&self) -> Option<String> {
        if self.from_roster.is_empty() {
            return None;
        }
        Some(format!(
            "effort {}, thinking {}; roster.yaml set {}",
            self.effort.as_deref().unwrap_or("unset"),
            self.thinking.as_deref().unwrap_or("unset"),
            self.from_roster.join(", ")
        ))
    }
}

/// `effective_grants.unconfined`: who an unconfined session's commands ran as.
#[derive(Debug, Default, Clone, Deserialize, PartialEq, Eq)]
struct TraceUnconfined {
    #[serde(default)]
    user: Option<String>,
    #[serde(default)]
    home: Option<String>,
}

/// The two keys every trace line carries, read for the first and last line of a trace whose
/// ending is not recorded.
#[derive(Debug, Default, Deserialize)]
struct EventStamp {
    #[serde(default)]
    event_type: Option<String>,
    #[serde(default)]
    timestamp: Option<u64>,
}

/// What a trace's first and last lines say, for a session no `session_end` closed: a process
/// killed outright leaves its trace exactly that way, often with its last line half-written.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
struct TraceTail {
    /// `timestamp` of the first line read.
    first_timestamp: Option<u64>,
    /// `event_type` and `timestamp` of the last line read.
    last_event: Option<(String, u64)>,
    /// The 1-based number of a final line that is not valid JSON, skipped rather than refused.
    torn_line: Option<usize>,
}

/// `session_start.capsule_block`: whether the block was the standard one and the parts the
/// manifest omitted. `received` is not read: the header names only what was left out.
#[derive(Debug, Deserialize)]
struct TraceCapsuleBlock {
    standard: bool,
    #[serde(default)]
    omitted: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct SessionStartEvent {
    session_id: String,
    capsule_name: String,
    capsule_version: String,
    model: String,
    /// `inference.max_turns`, `None` for no cap.
    max_turns: Option<u32>,
    /// Capability categories the manifest granted anything under.
    #[serde(default)]
    capabilities: Vec<String>,
    /// Names of the tools offered to the model.
    #[serde(default)]
    tools_declared: Vec<String>,
    /// The strongest containment class asked for, and the class the session's commands ran under:
    /// the class of the tier the session applied, which a declaration below `sealed` keeps below
    /// what the host could back. Absent on a trace from a runtime predating the keys.
    #[serde(default)]
    containment_declared: Option<String>,
    #[serde(default)]
    containment_achieved: Option<String>,
    /// The scope report, read for its `unconfined` object alone. Absent under
    /// `trace.records: light`.
    #[serde(default)]
    effective_grants: Option<TraceGrants>,
    /// `trace.records: light` only: the SHA-256 of the grant set a full record would carry.
    #[serde(default)]
    effective_grants_sha256: Option<String>,
    /// `trace.records: light` only: an unconfined session's `effective_grants.unconfined`,
    /// mirrored to the top level.
    #[serde(default)]
    unconfined: Option<TraceUnconfined>,
    /// `"light"` under `trace.records: light`; absent on a full record.
    #[serde(default)]
    trace_records: Option<String>,
    #[serde(default)]
    workdir_exec: Option<bool>,
    /// Where the host's permission to create an unprivileged user namespace came from;
    /// `null` off Linux.
    #[serde(default)]
    userns_grant: Option<String>,
    /// `"manifest"`, `"cli"` or `"none"` — where the system prompt in effect came from.
    #[serde(default)]
    system_prompt_source: Option<String>,
    /// The resolved prompt's hash, before the runtime prepends its `[Capsule]` block, and a
    /// blob name in its own right under `trace.capture: content`.
    #[serde(default)]
    system_prompt_sha256: Option<String>,
    /// What the `[Capsule]` block held; absent from a trace written before the key, `null` for a
    /// session with no agent loop.
    #[serde(default)]
    capsule_block: Option<TraceCapsuleBlock>,
    /// The session that spawned this one, and the delegation that created it. Both absent from
    /// the record for a capsule nobody delegated.
    #[serde(default)]
    spawned_by: Option<String>,
    #[serde(default)]
    delegation_id: Option<String>,
    /// The formation this session is a member of. Absent for a session in no formation.
    #[serde(default)]
    formation_id: Option<String>,
    /// The staged artifacts whose `murmur.lock` pin a running capsule fetched. Absent on a trace
    /// from a runtime predating the key, which reads as none.
    #[serde(default)]
    runtime_artifacts: Vec<RuntimeArtifactEntry>,
    /// The deadline the session ran under, its own or inherited; `null` or absent for none.
    #[serde(default)]
    deadline: Option<SessionDeadline>,
}

/// `session_start.deadline`.
#[derive(Debug, Clone, Deserialize)]
struct SessionDeadline {
    at: String,
    secs: u64,
    notice_secs: u64,
    /// `"own"` or `"inherited"`. Absent on a trace from a runtime predating the key, whose deadline
    /// was always its own.
    #[serde(default)]
    source: Option<String>,
}

/// The `source` value an inherited deadline's records carry.
const INHERITED_SOURCE: &str = capsule_runtime::session_status::DeadlineSource::Inherited.as_str();

/// One element of `session_start.runtime_artifacts`.
#[derive(Debug, Deserialize)]
struct RuntimeArtifactEntry {
    name: String,
    version: String,
    /// The session whose `manage.pull()` wrote the pin.
    #[serde(default)]
    session: String,
}

#[derive(Debug, Deserialize)]
struct InferenceEvent {
    turn: u32,
    decision: String,
    /// The provider's own stop reason for this turn. Absent on a record no driver response was
    /// parsed for — a hook's `run-inference` and the `process` transport.
    #[serde(default)]
    stop_reason: Option<String>,
    #[serde(default)]
    tool_name: Option<String>,
    /// `hook:<name>` when a hook produced this completion through `run-inference`. Absent on
    /// an agent-loop turn, which is how the Wire section and the divergence comparison — both
    /// of which pair records by turn — keep a hook's completion out of a turn's own record.
    #[serde(default)]
    origin: Option<String>,
    /// The driver choice that served an agent-loop turn, written only by a capsule that declares
    /// `inference.alternates`, beside `model`.
    #[serde(default)]
    driver_choice: Option<String>,
    #[serde(default)]
    model: Option<String>,
    /// The tokens this call counts toward the session's totals. Both absent on a failed call
    /// that counts toward nothing. Read only for a trace no `session_end` closed, whose totals
    /// are summed from these.
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    /// The provider's own counts, each written only when the driver reported it.
    #[serde(default)]
    input_tokens_actual: Option<u64>,
    #[serde(default)]
    output_tokens_actual: Option<u64>,
    #[serde(default)]
    cached_tokens: Option<u64>,
    #[serde(default)]
    cache_write_tokens: Option<u64>,
    #[serde(default)]
    thinking_tokens: Option<u64>,
    /// The four wire hashes. All absent under `trace.capture: none`, and on a record the
    /// runtime did not build the request for.
    #[serde(default)]
    system_sha: Option<String>,
    #[serde(default)]
    tools_sha: Option<String>,
    #[serde(default)]
    response_sha: Option<String>,
    #[serde(default)]
    message_shas: Vec<String>,
    /// Why the call failed, on a record whose `decision` is `"error"`. Absent on every call that
    /// returned an answer.
    #[serde(default)]
    error_code: Option<String>,
    /// The failure in words, credentials already redacted by the runtime.
    #[serde(default)]
    error: Option<String>,
    /// The HTTP status the runtime's credential gateway received for the failed call.
    #[serde(default)]
    provider_status: Option<u16>,
    /// The output cap the request carried as `max_tokens`. Written on every `transport: http`
    /// line; absent on a `transport: process` line and on a line from an older runtime.
    #[serde(default)]
    max_output_tokens: Option<u32>,
    /// The driver config the call's driver ran with, credentials already redacted, beside
    /// `max_output_tokens`. `None` both when the key is absent and when it is `null`; the two
    /// are told apart by `max_output_tokens`.
    #[serde(default)]
    driver_config: Option<serde_json::Value>,
    /// How many attempts the call took, written only when it took more than one.
    #[serde(default)]
    attempts: Option<u32>,
    /// Why a call whose last attempt failed transiently was not made again.
    #[serde(default)]
    retry_stopped: Option<String>,
    /// Milliseconds from the attempt's start until the request reached the runtime's credential
    /// gateway. The outer `None` is an absent key — no runtime gateway — and the inner one a
    /// `null`: no request reached it.
    #[serde(default, deserialize_with = "present_key")]
    gateway_reached_ms: Option<Option<u64>>,
    /// Milliseconds from the attempt's start until the provider's response head arrived, on the
    /// same terms as `gateway_reached_ms`.
    #[serde(default, deserialize_with = "present_key")]
    upstream_responded_ms: Option<Option<u64>>,
}

/// A key whose `null` means something other than its absence: `Some(None)` for `null`, and
/// `None`, through `#[serde(default)]`, for no key.
fn present_key<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

impl InferenceEvent {
    /// What the spend meter was charged for this call, as far as the line states it: the
    /// provider's request (`input + cached + cache_write`) and output when the driver reported
    /// both counts, the runtime's own `input_tokens + output_tokens` otherwise. Thinking is never
    /// added. An agent-loop call that failed with no provider report carries neither token key
    /// and reads `0`, although the meter charged it the runtime's input estimate.
    fn charge(&self) -> u64 {
        match (self.input_tokens_actual, self.output_tokens_actual) {
            (Some(input), Some(output)) => input
                .saturating_add(self.cached_tokens.unwrap_or(0))
                .saturating_add(self.cache_write_tokens.unwrap_or(0))
                .saturating_add(output),
            _ => self
                .input_tokens
                .unwrap_or(0)
                .saturating_add(self.output_tokens.unwrap_or(0)),
        }
    }

    /// The call's failure, when the record says it failed.
    fn failure(&self) -> Option<FailedCall> {
        self.error_code.as_ref().map(|code| FailedCall {
            error_code: code.clone(),
            error: self.error.clone().unwrap_or_default(),
            provider_status: self.provider_status,
            retry: self.call_suffix(),
        })
    }

    /// `  attempts N`, `  retry stopped: <reason>` and the gateway timing
    /// (`  gateway 12ms  responded 1.4s`, `  gateway 12ms  no response`, `  gateway not reached`),
    /// each when the record carries it.
    fn call_suffix(&self) -> String {
        let mut suffix = String::new();
        if let Some(attempts) = self.attempts {
            suffix.push_str(&format!("  attempts {attempts}"));
        }
        if let Some(stopped) = &self.retry_stopped {
            suffix.push_str(&format!("  retry stopped: {stopped}"));
        }
        match (
            self.gateway_reached_ms,
            self.upstream_responded_ms.flatten(),
        ) {
            (None, _) => {}
            (Some(None), _) => suffix.push_str("  gateway not reached"),
            (Some(Some(reached)), Some(responded)) => suffix.push_str(&format!(
                "  gateway {}  responded {}",
                fmt_dur(reached),
                fmt_dur(responded)
            )),
            (Some(Some(reached)), None) => {
                suffix.push_str(&format!("  gateway {}  no response", fmt_dur(reached)));
            }
        }
        suffix
    }

    /// A failed call of the agent loop's own: recorded on its turn, never counted as one.
    fn is_failed_agent_loop_call(&self) -> bool {
        self.origin.is_none() && self.error_code.is_some()
    }

    /// Whether `mur trace steps` counts this record as one of the session's turns.
    fn is_steps_turn(&self) -> bool {
        self.origin.is_none() && !self.is_failed_agent_loop_call()
    }
}

/// One model call that failed, as its `inference` record names it.
#[derive(Debug, Clone)]
struct FailedCall {
    error_code: String,
    error: String,
    provider_status: Option<u16>,
    /// [`InferenceEvent::call_suffix`] of the record.
    retry: String,
}

impl FailedCall {
    /// `credential_rejected  HTTP 401`: the code, then the status when the provider answered.
    fn label(&self) -> String {
        match self.provider_status {
            Some(status) => format!("{}  HTTP {status}", self.error_code),
            None => self.error_code.clone(),
        }
    }
}

/// The most of a failed call's `error` the Turns section prints, in characters.
const FAILED_CALL_ERROR_CHARS: usize = 200;

#[derive(Debug, Deserialize)]
struct ToolCallEvent {
    #[serde(default)]
    turn: u32,
    tool_name: String,
    #[serde(default)]
    input: Option<serde_json::Value>,
    duration_ms: u64,
    status: String,
    /// The tool's self-declared state effect for this call (`read`/`mutate`), as recorded
    /// by the runtime from `tool-result.metadata`. Absent when the tool declared nothing.
    #[serde(default)]
    state_effect: Option<String>,
    /// The resource this call addressed, as declared by the tool and recorded verbatim by
    /// the runtime from `tool-result.metadata`. Absent when the tool declared nothing, in
    /// which case identity falls back to [`extract_tracked_path`].
    #[serde(default)]
    resource_id: Option<String>,
    /// The provider's id for this call; a code mode program's calls name the code mode call
    /// they ran in by it, through `repl_call_id`.
    #[serde(default)]
    tool_call_id: Option<String>,
    /// `code_mode` for a call a code mode program made through `murmur:bus`; absent for the
    /// model's own call.
    #[serde(default)]
    origin: Option<String>,
    /// The `tool_call_id` of the code mode call the program ran in. `null` when that call
    /// carried none, and absent on every call that is not a code mode program's.
    #[serde(default)]
    repl_call_id: Option<String>,
    /// Why the runtime refused a code mode program's call; absent for a call that ran.
    #[serde(default)]
    refusal: Option<String>,
    /// The `effect_started` line this call was journaled as; absent for a call that was not.
    #[serde(default)]
    effect_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct SkillCallEvent {
    #[serde(default)]
    turn: u32,
    skill_name: String,
    duration_ms: u64,
    status: String,
    /// The skill's `murmur.lock` origin (`operator` / `runtime`) and the trust class derived
    /// from it. Both empty on a trace from a runtime predating the keys, which renders as an
    /// operator skill always did.
    #[serde(default)]
    origin: String,
    #[serde(default)]
    trust: String,
    /// As on `tool_call`.
    #[serde(default)]
    effect_id: Option<String>,
}

impl SkillCallEvent {
    /// ` (runtime/untrusted)`-style annotation for a skill whose guidance reached the model
    /// fenced, and nothing for every other skill.
    fn untrusted_marker(&self) -> Option<String> {
        (capsule_runtime::TrustClass::parse(&self.trust)
            == Some(capsule_runtime::TrustClass::Untrusted))
        .then(|| format!("{}/{}", self.origin, self.trust))
    }
}

/// One `artifact_pulled` record: an artifact a running capsule fetched through `manage.pull()` or
/// `pull-artifact`.
#[derive(Debug, Deserialize)]
struct ArtifactPulledEvent {
    name: String,
    version: String,
    #[serde(default)]
    runtime: String,
    #[serde(default)]
    origin: String,
    #[serde(default)]
    trust: String,
    /// Absent on a trace written before the field existed.
    #[serde(default)]
    fetched_from: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ShellEvent {
    exit_code: i32,
    duration_ms: u64,
    /// The program that ran, as the runtime resolved it. Rendered on the shell row of the
    /// `steps` tree; absent on a trace from a runtime predating the key.
    #[serde(default)]
    binary: Option<String>,
    /// As on `tool_call`.
    #[serde(default)]
    effect_id: Option<String>,
    /// `"stalled"` when the runtime killed the command under `lifecycle.shell_stall_stop_secs`.
    #[serde(default)]
    stopped: Option<String>,
}

/// A call the runtime journaled before dispatching it. Its outcome lines name the same
/// `effect_id`; one no outcome names started and recorded nothing after.
#[derive(Debug, Deserialize)]
struct EffectStartedEvent {
    effect_id: String,
    #[serde(default)]
    kind: String,
    tool_name: String,
    #[serde(default)]
    command: Option<String>,
    #[serde(default)]
    input: Option<serde_json::Value>,
}

/// The calls a resumed-from session journaled with no outcome, recorded in the resuming session.
#[derive(Debug, Deserialize)]
struct EffectsUnfinishedEvent {
    from_session: String,
    #[serde(default)]
    effects: Vec<UnfinishedEffectEntry>,
}

/// One element of `effects_unfinished.effects`; `steps` names each by its id.
#[derive(Debug, Deserialize)]
struct UnfinishedEffectEntry {
    effect_id: String,
}

/// A shell command moved to the background: it outran `lifecycle.shell_grace_secs`, or the call
/// waiting on it was abandoned or its task canceled.
#[derive(Debug, Deserialize)]
struct ShellDetachedEvent {
    work_id: String,
    #[serde(default)]
    binary: Option<String>,
    /// Absent when the session declared no grace, so the command was demoted by an abandoned
    /// call or a cancel.
    #[serde(default)]
    grace_ms: Option<u64>,
}

/// That command finishing, carrying the same `work_id` and the id of the task it was enqueued as.
#[derive(Debug, Deserialize)]
struct ShellCompletedEvent {
    work_id: String,
    #[serde(default)]
    binary: Option<String>,
    exit_code: i32,
    duration_ms: u64,
    output_path: String,
    status: String,
    /// `"stalled"` when the runtime killed the command under `lifecycle.shell_stall_stop_secs`.
    #[serde(default)]
    stopped: Option<String>,
}

/// A shell command that made no progress for `lifecycle.shell_stall_secs` (`noted`), made
/// progress again (`resumed`), or was killed under `lifecycle.shell_stall_stop_secs` (`stopped`).
#[derive(Debug, Deserialize)]
struct ShellStalledEvent {
    action: String,
    #[serde(default)]
    work_id: Option<String>,
    #[serde(default)]
    binary: Option<String>,
    #[serde(default)]
    pid: Option<u32>,
    #[serde(default)]
    age_ms: u64,
    #[serde(default)]
    quiet_ms: u64,
    #[serde(default)]
    cpu_ms: u64,
    #[serde(default)]
    output_bytes: u64,
    #[serde(default)]
    processes: Vec<StalledProcessEntry>,
    #[serde(default)]
    processes_omitted: u32,
    #[serde(default)]
    wait_unavailable: Option<String>,
}

/// One element of `shell_stalled.processes`.
#[derive(Debug, Deserialize)]
struct StalledProcessEntry {
    pid: u32,
    name: String,
    state: String,
    #[serde(default)]
    wait: Option<String>,
    /// Present only on the runtime's relay into the session's PID namespace, whose wait is not
    /// read.
    #[serde(default)]
    note: Option<String>,
}

impl ShellStalledEvent {
    /// `<action>  <binary>  [<work id>]  age <d>  quiet <d>  cpu <d>  output <n> B`.
    fn head(&self) -> String {
        let mut row = format!("{}  {}", self.action, self.binary.as_deref().unwrap_or("—"));
        if let Some(work_id) = &self.work_id {
            row.push_str(&format!("  {}", fmt_id_short(work_id, 12)));
        }
        if let Some(pid) = self.pid {
            row.push_str(&format!("  pid {pid}"));
        }
        row.push_str(&format!(
            "  age {}  quiet {}  cpu {}  output {} B",
            fmt_dur(self.age_ms),
            fmt_dur(self.quiet_ms),
            fmt_dur(self.cpu_ms),
            self.output_bytes
        ));
        row
    }

    /// `<name> <state> <wait>` per process, `wait unavailable` for a waiting process whose wait
    /// channel the host did not expose, nothing after the state for a running one, and `mur`'s
    /// own process, wait not shown, for the runtime's relay, which carries a `note`.
    fn process_parts(&self) -> Vec<String> {
        let mut parts: Vec<String> = self
            .processes
            .iter()
            .map(|process| {
                let wait = match (&process.wait, process.state.as_str()) {
                    _ if process.note.is_some() => {
                        ", mur's own process, wait not shown".to_string()
                    }
                    (Some(wait), _) => format!(" {wait}"),
                    (None, "running" | "zombie" | "dead") => String::new(),
                    (None, _) => " wait unavailable".to_string(),
                };
                format!("{} ({}) {}{wait}", process.name, process.pid, process.state)
            })
            .collect();
        if self.processes_omitted > 0 {
            parts.push(format!("{} more", self.processes_omitted));
        }
        parts
    }

    /// The `trace show` rows: the head, then one indented row per process and the reason a wait
    /// channel was unavailable.
    fn show_rows(&self) -> Vec<String> {
        std::iter::once(self.head())
            .chain(
                self.process_parts()
                    .into_iter()
                    .map(|part| format!("  {part}")),
            )
            .chain(
                self.wait_unavailable
                    .iter()
                    .map(|reason| format!("  wait unavailable: {reason}")),
            )
            .collect()
    }

    /// The `trace steps` row: the head and every process on one line.
    fn steps_row(&self) -> String {
        let parts = self.process_parts();
        if parts.is_empty() {
            self.head()
        } else {
            format!("{}  {}", self.head(), parts.join(", "))
        }
    }
}

/// One answered `background-command` call on a demoted command.
#[derive(Debug, Deserialize)]
struct BackgroundCommandEvent {
    work_id: String,
    operation: String,
    state: String,
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(default)]
    waited_ms: Option<u64>,
    /// The code mode artifact, for a code mode work id.
    #[serde(default)]
    artifact: Option<String>,
}

/// The call that opened a code mode instance.
#[derive(Debug, Deserialize)]
struct CodeModeInstanceStartEvent {
    artifact: String,
    instance: u64,
}

/// A code mode instance ended.
#[derive(Debug, Deserialize)]
struct CodeModeInstanceEndEvent {
    artifact: String,
    instance: u64,
    reason: String,
    calls: u64,
    #[serde(default)]
    message: Option<String>,
}

/// A call to the code mode tool moved to the background.
#[derive(Debug, Deserialize)]
struct CodeModeDetachEvent {
    artifact: String,
    instance: u64,
    work_id: String,
    after_ms: u64,
}

/// That command still running when the session ended, so its result was lost.
#[derive(Debug, Deserialize)]
struct ShellAbandonedEvent {
    work_id: String,
    #[serde(default)]
    binary: Option<String>,
    running_ms: u64,
}

/// A demoted command a later resume found unaccounted for, appended to the trace of the session
/// that started it. Carries no exit code, duration or output path, because none exists.
#[derive(Debug, Deserialize)]
struct ShellLostEvent {
    work_id: String,
    #[serde(default)]
    binary: Option<String>,
    detached_at_ms: u64,
    reconciled_by_session: String,
}

#[derive(Debug, Deserialize)]
struct CompactionEvent {
    turn: u32,
    tokens_before: u64,
    tokens_after: u64,
}

/// Compaction was attempted and declined; the session continued over budget. Zero or more
/// per session, each naming the turn that tripped the threshold and why the context was left
/// alone.
#[derive(Debug, Deserialize)]
struct CompactionDeclinedEvent {
    turn: u32,
    tokens: u64,
    reason: String,
}

/// A rewritten conversation failed the record check and was not saved. Rendered as a steps row
/// naming the rewrite and the first fault; the trace line lists the rest.
#[derive(Debug, Deserialize)]
struct RecordCheckFailedEvent {
    /// `"compaction"` or `"truncation"`.
    rewrite: String,
    faults_total: u32,
    #[serde(default)]
    faults: Vec<RecordFaultEntry>,
}

impl RecordCheckFailedEvent {
    /// `<rewrite>  <faults_total> faults  first: <check> at <index>`, the part of the row after
    /// the event type.
    fn row(&self) -> String {
        format!(
            "{}  {} faults{}",
            self.rewrite,
            self.faults_total,
            self.faults
                .first()
                .map(|fault| format!("  first: {} at {}", fault.check, fault.index))
                .unwrap_or_default()
        )
    }
}

/// One entry of `record_check_failed.faults`: the rule broken and where in the rewrite.
#[derive(Debug, Deserialize)]
struct RecordFaultEntry {
    check: String,
    index: u32,
}

#[derive(Debug, Deserialize)]
struct SessionEndEvent {
    total_turns: u32,
    total_input_tokens: u64,
    total_output_tokens: u64,
    total_tool_calls: u32,
    total_shell_calls: u32,
    duration_ms: u64,
    exit_status: String,
}

#[derive(Debug, Deserialize)]
struct TaskStartEvent {
    task_id: String,
    /// Rendered on the task row of the `steps` tree. All five default to the empty string so a
    /// trace written before they existed still parses — an empty `context_id` is also what
    /// `mur run --resume` reports as a session it cannot continue.
    #[serde(default)]
    context_id: String,
    #[serde(default)]
    source: String,
    /// Why the task ran, and how far its content is trusted. Rendered together, inside the same
    /// parentheses as `source`, since neither answers the other's question.
    #[serde(default)]
    origin: String,
    #[serde(default)]
    trust: String,
    /// The queue lane the task waited in, which is what decided it ran when it did.
    #[serde(default)]
    lane: String,
    /// The delegation whose completion this task is. Absent on every task but a completion from
    /// a child this capsule launched, so it is rendered only when the record carries one.
    #[serde(default)]
    delegation_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TaskEndEvent {
    task_id: String,
    exit_status: String,
    duration_ms: u64,
    turns: u32,
    input_tokens: u64,
    output_tokens: u64,
    /// Times an `on-task-end` hook reopened this task before it ended. Absent in
    /// pre-slice traces, so it defaults to 0.
    #[serde(default)]
    reopen_count: u32,
    /// How many of this task's agent-loop turns stopped at the output cap. Absent in traces
    /// written before the runtime counted them, so it defaults to 0.
    #[serde(default)]
    capped_turns: u32,
    /// How `lifecycle.keep_working` went for this task; absent when the capsule does not set it.
    #[serde(default)]
    keep_working: Option<KeepWorkingEnd>,
    /// How `lifecycle.done_check` went for this task; absent when the capsule does not set it.
    #[serde(default)]
    done_check: Option<DoneCheckEnd>,
}

/// `task_end.done_check`. Every field defaults, so a partial object still parses.
#[derive(Debug, Deserialize)]
struct DoneCheckEnd {
    #[serde(default)]
    reopens: u32,
    #[serde(default)]
    limit: u32,
    /// The last run's verdict; `null` when the check never ran.
    #[serde(default)]
    met: Option<bool>,
    /// `limit`, `max_turns`, `spend_ceiling` or `deadline`; `null` otherwise.
    #[serde(default)]
    stopped_by: Option<String>,
}

impl DoneCheckEnd {
    /// The Turns section's `done check:` line for one task.
    fn line(&self) -> String {
        let verdict = match self.met {
            Some(true) => "met",
            Some(false) => "not met",
            None => "not run",
        };
        let line = format!(
            "done check: {verdict}  reopens {} of {}",
            self.reopens, self.limit
        );
        match &self.stopped_by {
            Some(stop) => format!("{line} (stopped by {stop})"),
            None => line,
        }
    }
}

/// One run of `lifecycle.done_check`'s command. Every field defaults, so a line missing one still
/// parses.
#[derive(Debug, Deserialize)]
struct DoneCheckEvent {
    /// 1-based ordinal of this run within its task.
    #[serde(default)]
    number: u32,
    /// `passed`, `failed`, `timed_out`, `stopped` or `not_started`.
    #[serde(default)]
    outcome: String,
    /// `null` for a run that did not exit on its own or did not start.
    #[serde(default)]
    exit_code: Option<i32>,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    reopened: bool,
}

impl DoneCheckEvent {
    /// `<number>: <outcome> exit <code|->  <ms> ms  reopened|not reopened`, the part `show` and
    /// `steps` render alike.
    fn detail(&self) -> String {
        format!(
            "{}: {} exit {}  {} ms  {}",
            self.number,
            self.outcome,
            self.exit_code
                .map_or_else(|| "-".to_string(), |code| code.to_string()),
            self.duration_ms,
            if self.reopened {
                "reopened"
            } else {
                "not reopened"
            }
        )
    }
}

/// `task_end.keep_working`. Every field defaults, so a partial object still parses.
#[derive(Debug, Deserialize)]
struct KeepWorkingEnd {
    #[serde(default)]
    used: u32,
    #[serde(default)]
    limit: u32,
    /// `limit`, `max_turns`, `spend_ceiling`, `deadline` or `no_session`; `null` when the task
    /// ended on anything else.
    #[serde(default)]
    stopped_by: Option<String>,
}

impl KeepWorkingEnd {
    /// The Turns section's `kept working:` line for one task.
    fn line(&self) -> String {
        match &self.stopped_by {
            Some(stop) => format!(
                "kept working: {} of {} (stopped by {stop})",
                self.used, self.limit
            ),
            None => format!("kept working: {} of {}", self.used, self.limit),
        }
    }
}

/// `lifecycle.keep_working` sent its message after a turn end. Every field defaults, so a line
/// missing one still parses.
#[derive(Debug, Deserialize)]
struct KeepWorkingEvent {
    /// 1-based ordinal of this continuation within its task.
    #[serde(default)]
    number: u32,
    #[serde(default)]
    limit: u32,
    /// `null` when `inference.max_turns` sets no cap.
    #[serde(default)]
    turns_remaining: Option<u32>,
    #[serde(default)]
    message_bytes: u64,
}

impl KeepWorkingEvent {
    /// `<number> of <limit>  turns remaining <n>  message <bytes> bytes`, the part `show` and
    /// `steps` render alike.
    fn detail(&self) -> String {
        format!(
            "{} of {}  turns remaining {}  message {} bytes",
            self.number,
            self.limit,
            self.turns_remaining
                .map_or_else(|| "no cap".to_string(), |turns| turns.to_string()),
            self.message_bytes
        )
    }
}

/// A person stopped this task, and what the runtime left running when it stopped.
///
/// `task_id` is not captured: `mur trace show` renders these in file order alongside the task
/// they belong to, and serde ignores unknown JSON fields, so omitting it is not a parse risk.
#[derive(Debug, Deserialize)]
struct TaskCanceledEvent {
    /// `"queued"`, `"turn"`, `"inference"`, `"input"` or `"delegation"`.
    phase: String,
    #[serde(default)]
    detached_work_ids: Vec<String>,
    #[serde(default)]
    delegation_ids: Vec<String>,
}

/// A queued task the session refused when it stopped taking work. It never started, so this is
/// its only record.
#[derive(Debug, Deserialize)]
struct TaskRejectedEvent {
    task_id: String,
    /// `"a2a"`, `"detached_shell"` or `"detached_lost"`.
    #[serde(default)]
    source: Option<String>,
    /// `"session_ended"` or `"session_stopped"`.
    cause: String,
}

/// A formation member's lifeline closed: its formation ended, and that began this session's
/// wind-down.
#[derive(Debug, Deserialize)]
struct FormationEndedEvent {
    formation_id: String,
}

/// One `session-status` call and the object it returned.
#[derive(Debug, Deserialize)]
struct SessionStatusEvent {
    status: serde_json::Value,
}

/// The one deadline notice, and the tool result that carried it.
#[derive(Debug, Deserialize)]
struct DeadlineNoticeEvent {
    tool_name: String,
    deadline_at: String,
    left_secs: u64,
}

/// The session reached its deadline, own or inherited, and that began its wind-down.
#[derive(Debug, Deserialize)]
struct DeadlineReachedEvent {
    deadline_at: String,
    deadline_secs: u64,
    /// As on `session_start.deadline`; absent reads as `"own"`.
    #[serde(default)]
    source: Option<String>,
}

impl DeadlineReachedEvent {
    fn inherited(&self) -> bool {
        self.source.as_deref() == Some(INHERITED_SOURCE)
    }
}

/// A delegated child's spawner lifeline closed: the session that delegated to it ended, and that
/// began this session's wind-down. Both lineage keys are absent for a session launched with a
/// lifeline but no spawner handle.
#[derive(Debug, Deserialize)]
struct SpawnerEndedEvent {
    #[serde(default)]
    spawned_by: Option<String>,
    #[serde(default)]
    delegation_id: Option<String>,
}

/// A task attempt failed, and why.
#[derive(Debug, Deserialize)]
struct TaskFailedEvent {
    /// Absent for a run no task was started for.
    #[serde(default)]
    task_id: Option<String>,
    #[serde(default)]
    turn: Option<u32>,
    cause: String,
    reason: String,
}

/// One `on-task-end` hook reopened the task. New event type; older `mur` binaries
/// route it through the `Unknown` catch-all, this one surfaces it.
///
/// `task_id` is not captured here: `mur trace show` never needs to distinguish
/// reopens by task, and serde ignores unknown JSON fields by default (no
/// `deny_unknown_fields` on this struct), so omitting it is not a parse risk.
#[derive(Debug, Deserialize)]
struct TaskReopenedEvent {
    hook_name: String,
    reason: String,
    reopen_number: u32,
    /// `"continued"` or `"restarted"`: what the next attempt starts from. Absent from a trace
    /// whose runtime did not record it.
    #[serde(default)]
    attempt_context: Option<String>,
    /// The turns the next attempt is handed. Absent on the same terms as `attempt_context`.
    #[serde(default)]
    turns_remaining: Option<u32>,
}

/// A task continued once with one round of handed-off work's outcomes: every `call-member`
/// answer and `delegate-task` outcome, delivered once nothing the task handed off was outstanding.
/// Every field defaults, so a line missing one still parses.
#[derive(Debug, Deserialize)]
struct TaskContinuedEvent {
    /// 1-based ordinal of this continuation within its task.
    #[serde(default)]
    continuation_number: u32,
    /// The `mcl_` id of every call whose outcome this continuation delivered.
    #[serde(default)]
    member_calls: Vec<String>,
    /// The `dlg_` id of every delegation whose outcome this continuation delivered.
    #[serde(default)]
    delegations: Vec<String>,
    /// How long the task waited for the round to end.
    #[serde(default)]
    waited_ms: u64,
}

/// What an `on-task-start` hook proposed as context and what the runtime did with it. One
/// per task that had a seeding hook return something, including a rejection.
#[derive(Debug, Deserialize)]
struct ContextSeedEvent {
    hook_name: String,
    /// Tokens actually committed to the head of the context; `0` on a rejection.
    tokens: u64,
    proposed_tokens: u64,
    budget_tokens: u64,
    /// `"seeded"`, `"trimmed"`, `"compacted"` or `"rejected"`.
    outcome: String,
    /// Why nothing was committed. Written on `"rejected"` only.
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    message_ids: Vec<String>,
}

/// Retention deleted something. Rendered where it cannot be scrolled past: a session directory
/// that vanished with no explanation makes "where did my trace go" unanswerable, and this line is
/// the answer.
#[derive(Debug, Deserialize)]
struct RetentionEvent {
    /// `"sessions"` or `"records"`.
    store: String,
    /// `"max_sessions"`, `"max_age"` or `"max_messages"`.
    reason: String,
    removed: u32,
    #[serde(default)]
    targets: Vec<String>,
    /// Written for `"max_messages"` only.
    #[serde(default)]
    messages_dropped: Option<u64>,
}

/// A policy hook refused a call before it ran. Rendered where it cannot be scrolled past:
/// there is no `tool_call` or `shell` line for a denied call, so this record is the only
/// account of a call the model asked for and never got.
#[derive(Debug, Deserialize)]
struct CallDeniedEvent {
    turn: u32,
    /// `"on-shell"` or `"on-tool-call"`.
    event: String,
    hook_name: String,
    /// The resolved executable path for a shell call, the tool name otherwise.
    target: String,
    reason: String,
}

/// A tool call was refused before it ran because its input lacked a field the tool's
/// `input_schema` requires. A `tool_call` line with `status: "error"` sits beside it on both
/// transports; this record is the one that names the missing fields under every capture mode.
///
/// Only the fields its `steps` row reads; `turn`, `tool_call_id` and `reason` are on the record
/// too, and the tree places the row under its turn by `parent_id`.
#[derive(Debug, Deserialize)]
struct ToolInputRefusedEvent {
    tool_name: String,
    missing: Vec<String>,
}

/// A component call the wall-clock bound on its execution deadline stopped while it waited on the
/// host.
#[derive(Debug, Deserialize)]
struct CallDeadlineEvent {
    /// `capsule`, `driver`, `tool`, `hook` or `process_driver`.
    role: String,
    component: String,
    /// `instantiate`, `run`, a hook lifecycle function or a process driver function.
    call: String,
    deadline_seconds: u64,
}

impl CallDeadlineEvent {
    /// `call_deadline  driver stall-driver run  stopped at 3s`: what was stopped, as what, in
    /// which call, and the deadline it was stopped at.
    fn row(&self) -> String {
        format!(
            "call_deadline  {} {} {}  stopped at {}s",
            self.role, self.component, self.call, self.deadline_seconds
        )
    }
}

/// One `network_request` line: a request a guest sent through `wasi:http` on its own, straight to
/// its host or through its artifact's credential gateway, refusals included.
#[derive(Debug, Deserialize)]
struct NetworkRequestLine {
    #[serde(default)]
    component: String,
    /// `capsule`, `driver`, `tool`, `hook` or `process_driver`.
    #[serde(default)]
    role: String,
    #[serde(default)]
    scheme: String,
    /// Host, and `:port` when the request named one.
    #[serde(default)]
    host: Option<String>,
    #[serde(default)]
    method: String,
    /// `sent`, `refused` or `failed`.
    outcome: String,
    #[serde(default)]
    reason: Option<String>,
    #[serde(default)]
    http_status: Option<u16>,
    #[serde(default)]
    request_bytes: Option<u64>,
    #[serde(default)]
    response_bytes: Option<u64>,
    #[serde(default)]
    duration_ms: u64,
}

impl NetworkRequestLine {
    /// `network_request  GET https api.example.com  sent  200  12B→4.1KB  38ms  via tool fetcher`:
    /// the method, scheme and host, the outcome with its reason, the status, the request and
    /// response body sizes, the duration and the component that sent it.
    fn row(&self) -> String {
        let mut row = format!(
            "network_request  {} {} {}  {}",
            self.method,
            self.scheme,
            self.host.as_deref().unwrap_or("-"),
            self.outcome
        );
        if let Some(reason) = &self.reason {
            row.push(' ');
            row.push_str(reason);
        }
        if let Some(status) = self.http_status {
            row.push_str(&format!("  {status}"));
        }
        if let Some(sent) = self.request_bytes {
            let received = self
                .response_bytes
                .map_or_else(|| "-".to_string(), fmt_body_bytes);
            row.push_str(&format!("  {}→{received}", fmt_body_bytes(sent)));
        }
        row.push_str(&format!(
            "  {}  via {} {}",
            fmt_dur(self.duration_ms),
            self.role,
            self.component
        ));
        row
    }
}

/// A body size as a `network_request` row shows it: bytes under 1000, then decimal KB and MB to
/// one place.
fn fmt_body_bytes(bytes: u64) -> String {
    if bytes < 1_000 {
        format!("{bytes}B")
    } else if bytes < 1_000_000 {
        format!("{:.1}KB", bytes as f64 / 1_000.0)
    } else {
        format!("{:.1}MB", bytes as f64 / 1_000_000.0)
    }
}

/// A driver call failed transiently and was made again. The call's one `inference` line follows
/// its last attempt.
#[derive(Debug, Deserialize)]
struct InferenceRetryEvent {
    #[serde(default)]
    turn: u32,
    /// The attempt that failed, 1-based.
    attempt: u32,
    max_retries: u32,
    /// `"status"`, `"connection"` or `"driver"`.
    reason: String,
    #[serde(default)]
    provider_status: Option<u16>,
    delay_ms: u64,
    /// `hook:<name>` for a hook's `run-inference` call; absent for an agent-loop turn.
    #[serde(default)]
    origin: Option<String>,
    /// What the spend meter was charged for the failed attempt: `0` for a `"status"` or
    /// `"connection"` failure, the provider's counts or the input estimate for a `"driver"` one.
    #[serde(default)]
    charged_tokens: u64,
}

impl InferenceRetryEvent {
    /// `inference_retry  attempt 1 of 7  HTTP 429  wait 1.2s`: the attempt out of every attempt
    /// the call may make, the status or else the reason, the wait, and a hook's origin.
    fn row(&self) -> String {
        let cause = match self.provider_status {
            Some(status) => format!("HTTP {status}"),
            None => self.reason.clone(),
        };
        format!(
            "inference_retry  attempt {} of {}  {cause}  wait {}{}",
            self.attempt,
            self.max_retries.saturating_add(1),
            fmt_dur(self.delay_ms),
            self.origin
                .as_deref()
                .map(|origin| format!("  {origin}"))
                .unwrap_or_default()
        )
    }
}

/// A spend ceiling refused a driver call before it was sent. There is no `inference` line for a
/// refused call.
#[derive(Debug, Deserialize)]
struct SpendCeilingReachedEvent {
    /// `"session"` or `"machine"`.
    limit: String,
    ceiling: u64,
    used: u64,
    requested: u64,
    /// `hook:<name>` for a hook's `run-inference` call; absent for an agent-loop turn.
    #[serde(default)]
    origin: Option<String>,
}

/// The capsule manifest's own `capabilities.filesystem.read_only` rule refused a call before it
/// ran. Rendered where it cannot be scrolled past, and counted: a run where the capsule attempted
/// a protected write four times and was refused is a different result from one where it never
/// tried.
#[derive(Debug, Deserialize)]
struct ProtectedPathDeniedEvent {
    turn: u32,
    /// `"shell"` or `"tool"`.
    call: String,
    /// The resolved executable path for a shell call, the tool name otherwise.
    target: String,
    /// The resolved workdir-relative path.
    path: String,
    /// The declared `read_only` entry that covers `path`.
    rule: String,
    /// What identified the call as a write.
    signal: String,
}

/// A hook call that failed in a way the session survived. Rendered where it cannot be
/// scrolled past, because nothing else in the session says the hook did not run.
#[derive(Debug, Deserialize)]
struct HookDispatchErrorEvent {
    hook_name: String,
    /// The WIT lifecycle function the fault is attributed to, or `"drain"`.
    event: String,
    /// The unsupported `hook-output` arm, or the async failure that surfaced here.
    arm: String,
}

/// A warning a `transport: process` run raised. Rendered where it cannot be scrolled past: the
/// stderr line it was printed beside is long gone by the time a trace is read back.
#[derive(Debug, Deserialize)]
struct HarnessWarningEvent {
    code: String,
    message: String,
}

/// A turn the harness, or this runtime, ended in failure. Rendered for the same reason: it is
/// why the session has no result.
#[derive(Debug, Deserialize)]
struct HarnessFailedEvent {
    kind: String,
    message: String,
}

/// How a cancelled task's harness was stopped. Rendered so that "a kill was needed" — a harness
/// session that may not resume cleanly — is readable without reading the raw trace.
#[derive(Debug, Deserialize)]
struct HarnessInterruptEvent {
    method: String,
    delivered: bool,
    grace_ms: u64,
}

/// One report of the subscription windows a `transport: process` harness says are used.
/// Rendered as the latest window per name, under the harness section.
#[derive(Debug, Deserialize)]
struct HarnessQuotaEvent {
    windows: Vec<HarnessQuotaWindow>,
}

/// One window of a `harness_quota` record. A member the harness did not report is absent.
#[derive(Debug, Clone, Deserialize)]
struct HarnessQuotaWindow {
    name: String,
    used: Option<f64>,
    resets_at_ms: Option<u64>,
    window_minutes: Option<u64>,
    state: Option<String>,
}

impl HarnessQuotaWindow {
    /// `quota <name>: used <f>, resets <RFC 3339>, <n> min window, <state>`, each member the
    /// harness did not report left out.
    fn line(&self) -> String {
        let mut parts = Vec::new();
        if let Some(used) = self.used {
            parts.push(format!("used {used}"));
        }
        if let Some(at) = self.resets_at_ms {
            parts.push(format!("resets {}", fmt_timestamp_secs(at)));
        }
        if let Some(minutes) = self.window_minutes {
            parts.push(format!("{minutes} min window"));
        }
        if let Some(state) = &self.state {
            parts.push(state.clone());
        }
        if parts.is_empty() {
            parts.push("no members reported".to_string());
        }
        format!("quota {}: {}", self.name, parts.join(", "))
    }
}

/// The resource-plane and peer-file records are rendered as counts by outcome, so `outcome`
/// is the only field five of the nine event types contribute.
#[derive(Debug, Deserialize)]
struct OutcomeEvent {
    outcome: String,
}

#[derive(Debug, Deserialize)]
struct A2aSendEvent {
    peer_url: String,
}

/// One `delegation_start` record: a child that was launched, whatever became of it.
#[derive(Debug, Deserialize)]
struct DelegationStartEvent {
    delegation_id: String,
    capsule: String,
    version: String,
    child_session_id: String,
    child_workdir: String,
    /// Absent from a session recorded with its trace inside the workdir; the summary then names
    /// the child's trace from `child_workdir`.
    #[serde(default)]
    child_records_dir: Option<String>,
}

/// One `delegation` record: how a delegation ended. A refusal carries no ids, because it made no
/// delegation.
#[derive(Debug, Deserialize)]
struct DelegationEvent {
    capsule: String,
    version: String,
    #[serde(default)]
    delegation_id: Option<String>,
    #[serde(default)]
    child_session_id: Option<String>,
    outcome: String,
    #[serde(default)]
    reason: Option<String>,
}

/// One step of a plan's DAG as `plan_start` recorded it.
#[derive(Debug, Deserialize)]
struct PlanStepShape {
    step_id: String,
    /// `"tool"`, `"shell"` or `"capsule"`.
    kind: String,
    #[serde(default)]
    depends_on: Vec<String>,
    #[serde(default)]
    has_condition: bool,
}

#[derive(Debug, Deserialize)]
struct PlanStartEvent {
    plan_id: String,
    step_count: usize,
    #[serde(default)]
    steps: Vec<PlanStepShape>,
}

#[derive(Debug, Deserialize)]
struct PlanStepStartEvent {
    step_id: String,
    kind: String,
    #[serde(default)]
    depends_on: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct PlanStepEvent {
    plan_id: String,
    step_id: String,
    kind: String,
    /// `"success"`, `"failed"` or `"skipped"` — what the plan's own report settled this step as.
    status: String,
    #[serde(default)]
    attempts: u32,
    #[serde(default)]
    duration_ms: u64,
    #[serde(default)]
    error: Option<String>,
    /// The interpolated tool input. Absent for every kind but a tool step.
    #[serde(default)]
    input: Option<serde_json::Value>,
    /// What the tool declared about the call. Both absent when it declared nothing; both feed
    /// the same redundant-call analysis `tool_call` does.
    #[serde(default)]
    state_effect: Option<String>,
    #[serde(default)]
    resource_id: Option<String>,
}

#[derive(Debug, Deserialize)]
struct PlanEndEvent {
    plan_id: String,
    /// `"completed"` or `"failed"`.
    outcome: String,
    #[serde(default)]
    failed_step: Option<String>,
    #[serde(default)]
    steps_total: usize,
    #[serde(default)]
    steps_succeeded: usize,
    #[serde(default)]
    steps_failed: usize,
    #[serde(default)]
    steps_skipped: usize,
    #[serde(default)]
    duration_ms: u64,
    /// Why the run ended when the reason was not a step's own failure.
    #[serde(default)]
    reason: Option<String>,
}

/// A controller changed a setting or a secret over the control surface. A secret's line carries
/// no value.
#[derive(Debug, Deserialize)]
struct ControlChangeEvent {
    event_id: String,
    /// `"controller"` or `"agent"`.
    #[serde(default)]
    principal: Option<String>,
    /// `"setting"` or `"secret"`.
    kind: String,
    name: String,
    /// `"set"` or `"forget"`.
    action: String,
    #[serde(default)]
    previous: Option<serde_json::Value>,
    #[serde(default)]
    value: Option<serde_json::Value>,
    #[serde(default)]
    replaced: Option<bool>,
}

/// The control surface refused a request. `name` is absent when the caller did not authenticate.
#[derive(Debug, Deserialize)]
struct ControlRefusedEvent {
    #[serde(default)]
    principal: Option<String>,
    status: u16,
    reason: String,
    #[serde(default)]
    name: Option<String>,
}

/// The first inference call to use a setting value a controller set.
#[derive(Debug, Deserialize)]
struct ControlAppliedEvent {
    turn: u32,
    name: String,
    value: serde_json::Value,
    change_id: String,
}

/// The first inference call to send a tool array rebuilt after a mid-session install.
#[derive(Debug, Deserialize)]
struct ToolsRefreshedEvent {
    turn: u32,
    trigger: String,
    #[serde(default)]
    added: Vec<String>,
    #[serde(default)]
    removed: Vec<String>,
}

impl ToolsRefreshedEvent {
    /// `<trigger>  +<added>…  -<removed>…`, the part `show` and `steps` render alike.
    fn changes(&self) -> String {
        let added = self.added.iter().map(|name| format!("  +{name}"));
        let removed = self.removed.iter().map(|name| format!("  -{name}"));
        std::iter::once(self.trigger.clone())
            .chain(added)
            .chain(removed)
            .collect()
    }
}

#[derive(Debug, Deserialize)]
#[serde(tag = "event_type", rename_all = "snake_case")]
enum TraceEvent {
    SessionStart(SessionStartEvent),
    Inference(InferenceEvent),
    ToolCall(ToolCallEvent),
    SkillCall(SkillCallEvent),
    Shell(ShellEvent),
    ShellDetached(ShellDetachedEvent),
    ShellCompleted(ShellCompletedEvent),
    ShellStalled(ShellStalledEvent),
    ShellAbandoned(ShellAbandonedEvent),
    ShellLost(ShellLostEvent),
    EffectStarted(EffectStartedEvent),
    EffectsUnfinished(EffectsUnfinishedEvent),
    BackgroundCommand(BackgroundCommandEvent),
    CodeModeInstanceStart(CodeModeInstanceStartEvent),
    CodeModeInstanceEnd(CodeModeInstanceEndEvent),
    CodeModeDetach(CodeModeDetachEvent),
    Compaction(CompactionEvent),
    CompactionDeclined(CompactionDeclinedEvent),
    RecordCheckFailed(RecordCheckFailedEvent),
    ContextSeed(ContextSeedEvent),
    SessionEnd(SessionEndEvent),
    TaskStart(TaskStartEvent),
    TaskEnd(TaskEndEvent),
    TaskReopened(TaskReopenedEvent),
    TaskContinued(TaskContinuedEvent),
    KeepWorking(KeepWorkingEvent),
    DoneCheck(DoneCheckEvent),
    TaskCanceled(TaskCanceledEvent),
    TaskRejected(TaskRejectedEvent),
    TaskFailed(TaskFailedEvent),
    FormationEnded(FormationEndedEvent),
    SpawnerEnded(SpawnerEndedEvent),
    SessionStatus(SessionStatusEvent),
    DeadlineNotice(DeadlineNoticeEvent),
    DeadlineReached(DeadlineReachedEvent),
    CallDenied(CallDeniedEvent),
    ProtectedPathDenied(ProtectedPathDeniedEvent),
    ToolInputRefused(ToolInputRefusedEvent),
    HookDispatchError(HookDispatchErrorEvent),
    Retention(RetentionEvent),
    ResourceList(OutcomeEvent),
    ResourceRead(OutcomeEvent),
    PeerHandleMint(OutcomeEvent),
    PeerHandleRedeem(OutcomeEvent),
    PeerFileFetch(OutcomeEvent),
    /// Counted by who sent it: the A2A section reports how many tasks arrived from each kind
    /// of caller.
    A2aTaskReceived(ReceivedCallerFields),
    A2aSend(A2aSendEvent),
    DelegationStart(DelegationStartEvent),
    Delegation(DelegationEvent),
    MemberCallBusy(MemberCallBusyLine),
    MemberCallStart(MemberCallStartLine),
    MemberCall(MemberCallLine),
    MemberRequest(MemberRequestLine),
    NetworkRequest(NetworkRequestLine),
    PlanStart(PlanStartEvent),
    PlanStepStart(PlanStepStartEvent),
    PlanStep(PlanStepEvent),
    PlanEnd(PlanEndEvent),
    SpendCeilingReached(SpendCeilingReachedEvent),
    InferenceRetry(InferenceRetryEvent),
    CallDeadline(CallDeadlineEvent),
    HarnessWarning(HarnessWarningEvent),
    HarnessFailed(HarnessFailedEvent),
    HarnessInterrupt(HarnessInterruptEvent),
    HarnessQuota(HarnessQuotaEvent),
    ControlChange(ControlChangeEvent),
    ControlRefused(ControlRefusedEvent),
    ControlApplied(ControlAppliedEvent),
    ToolsRefreshed(ToolsRefreshedEvent),
    ArtifactPulled(ArtifactPulledEvent),
    #[serde(other)]
    Unknown,
}

// ── Computed metrics ──────────────────────────────────────────────────────────

struct CompactionRecord {
    turn: u32,
    tokens_before: u64,
    tokens_after: u64,
}

/// One `compaction_declined` record, surfaced in `mur trace show`.
struct CompactionDeclinedRecord {
    turn: u32,
    tokens: u64,
    reason: String,
}

struct ToolCallRecord {
    turn: u32,
    tool_name: String,
    input: Option<serde_json::Value>,
    status: String,
    duration_ms: u64,
    tool_call_id: Option<String>,
    /// Set for a call a code mode program made through `murmur:bus`; the Tool calls section
    /// prints such a call under the code mode call it ran in rather than on the turn line.
    code_mode: Option<CodeModeCall>,
}

/// What a code mode program's `tool_call` record adds to a model call's.
struct CodeModeCall {
    /// The `tool_call_id` of the code mode call the program ran in; `None` when the record
    /// names none.
    repl_call_id: Option<String>,
    refusal: Option<String>,
}

/// The `origin` of a call a code mode program made through `murmur:bus`.
const CODE_MODE_ORIGIN: &str = "code_mode";

/// One `inference` line, kept whole because three sections read different parts of it: the
/// Tool calls breakdown wants the decision, the Wire section wants the hashes, and `--body`
/// resolves a selector against them.
struct InferenceRecord {
    turn: u32,
    decision: String,
    /// `hook:<name>` when a hook produced this completion. A hook's record never carries
    /// hashes, and is never a turn of the agent loop.
    origin: Option<String>,
    system_sha: Option<String>,
    tools_sha: Option<String>,
    response_sha: Option<String>,
    message_shas: Vec<String>,
    /// The driver choice and model that served an agent-loop turn, on a capsule that declares
    /// alternates. `None` on every other record.
    served_by: Option<(String, String)>,
    /// Why the call failed, on a record that says it did.
    failure: Option<FailedCall>,
    /// How the call was sent, on a record that names it.
    settings: Option<CallSettings>,
}

/// One call's output cap and driver config, the Call settings section's grouping key beside the
/// caller.
#[derive(Debug, Clone, PartialEq)]
struct CallSettings {
    max_output_tokens: u32,
    /// `None` for a driver that saw no config.
    driver_config: Option<serde_json::Value>,
}

impl InferenceRecord {
    fn from_event(e: InferenceEvent) -> Self {
        let served_by = e
            .driver_choice
            .clone()
            .map(|choice| (choice, e.model.clone().unwrap_or_default()));
        let failure = e.failure();
        let settings = e.max_output_tokens.map(|max_output_tokens| CallSettings {
            max_output_tokens,
            driver_config: e.driver_config.clone(),
        });
        InferenceRecord {
            turn: e.turn,
            decision: e.decision,
            origin: e.origin,
            system_sha: e.system_sha,
            tools_sha: e.tools_sha,
            response_sha: e.response_sha,
            message_shas: e.message_shas,
            served_by,
            failure,
            settings,
        }
    }

    /// This record belongs to the agent loop's own turn sequence rather than to a hook.
    fn is_agent_loop(&self) -> bool {
        self.origin.is_none()
    }

    /// Whether the turn recorded any wire hash at all. `false` means the session ran under
    /// `trace.capture: none` — a different situation from a hash whose body was not stored.
    fn has_hashes(&self) -> bool {
        self.system_sha.is_some()
            || self.tools_sha.is_some()
            || self.response_sha.is_some()
            || !self.message_shas.is_empty()
    }
}

/// The provider's own token counts, summed over every turn that reported them. Absent when
/// no turn did — the runtime writes these keys only when the driver returned a `usage` block.
///
/// Each member is summed separately and stays absent until some turn reports it, so a transport
/// that carries only part of the set does not read as having reported the rest as zero. A
/// `transport: process` record carries no `*_actual` pair at all: the harness's own counts are
/// the session totals above, not a second measurement beside them.
#[derive(Default)]
struct ProviderTokens {
    input: Option<u64>,
    output: Option<u64>,
    cached: Option<u64>,
    cache_write: Option<u64>,
    thinking: Option<u64>,
}

impl ProviderTokens {
    /// Add one record's counts, leaving members it did not report untouched.
    fn add(&mut self, event: &InferenceEvent) {
        for (total, reported) in [
            (&mut self.input, event.input_tokens_actual),
            (&mut self.output, event.output_tokens_actual),
            (&mut self.cached, event.cached_tokens),
            (&mut self.cache_write, event.cache_write_tokens),
            (&mut self.thinking, event.thinking_tokens),
        ] {
            if let Some(reported) = reported {
                *total = Some(total.unwrap_or(0) + reported);
            }
        }
    }

    /// The reported members, each as `<label> <count>`, in a fixed order.
    fn parts(&self) -> Vec<String> {
        [
            ("in", self.input),
            ("out", self.output),
            ("cached", self.cached),
            ("cache write", self.cache_write),
            ("thinking", self.thinking),
        ]
        .into_iter()
        .filter_map(|(label, total)| total.map(|total| format!("{label} {}", fmt_thousands(total))))
        .collect()
    }
}

/// One `context_seed` record: what a seeding hook proposed, and what survived the budget.
struct ContextSeedRecord {
    hook_name: String,
    tokens: u64,
    proposed_tokens: u64,
    budget_tokens: u64,
    outcome: String,
    reason: Option<String>,
    message_ids: Vec<String>,
}

/// One `harness_warning`, `harness_failed` or `harness_interrupt` record, or the latest
/// `harness_quota` window of one name, already rendered as the single line `mur trace show`
/// prints for it.
struct HarnessLine(String);

/// One `hook_dispatch_error` record — a hook that failed without failing the session.
struct HookFailureRecord {
    hook_name: String,
    event: String,
    arm: String,
}

/// Outcome tallies for one plane's records, in outcome order so the rendering is stable.
type OutcomeCounts = BTreeMap<String, u32>;

struct SkillCallRecord {
    turn: u32,
    skill_name: String,
    status: String,
    duration_ms: u64,
    /// `runtime/untrusted` for a runtime-origin skill, `None` for every other.
    untrusted: Option<String>,
}

/// A call that re-observed a resource already observed earlier in the session with no
/// intervening call that changed it. "Observed" vs. "changed" is decided entirely by each
/// call's self-declared `state_effect` (see [`StateEffect`]); *which* resource was addressed
/// comes from [`resolve_resource_identity`]. The detector recognizes no tool or operation by
/// name, so a brand-new tool is handled correctly the moment its author declares its effects.
struct RedundantCallRecord {
    site: CallSite,
    /// The tool that made the call. `None` for a plan step, whose record names the step rather
    /// than the tool behind it — [`CallSite::label`] already identifies it.
    tool_name: Option<String>,
    /// The resolved resource identity — a tool-declared `resource_id` when present,
    /// otherwise a path sniffed from the call's input. Rendered verbatim, unlabeled.
    resource_id: String,
    /// The earlier site whose read of the same resource this call duplicates.
    prior: CallSite,
}

/// Where a call that touched a resource happened: a turn of the agent loop, or a step of a plan
/// run. Both are scored against one resource history, so a plan step that re-reads what an agent
/// turn already read is flagged, and the other way round.
#[derive(Clone)]
enum CallSite {
    Turn(u32),
    PlanStep { plan_id: String, step_id: String },
}

impl CallSite {
    fn label(&self) -> String {
        match self {
            CallSite::Turn(turn) => format!("turn {turn}"),
            CallSite::PlanStep { plan_id, step_id } => format!("plan {plan_id}/{step_id}"),
        }
    }
}

/// One plan run, as its `plan_start`, per-step lines and `plan_end` join up on the plan id.
///
/// A run with no `plan_end` is one this trace never saw finish; a step line naming a plan with no
/// `plan_start` opens a run of its own rather than being dropped.
struct PlanRunRecord {
    plan_id: String,
    /// How many steps the plan declared, from `plan_start`. `0` for a run with none.
    step_count: usize,
    /// The DAG as authored, from `plan_start`. Rendered in this order, so a step that never ran
    /// is still listed with what it would have waited on.
    declared: Vec<PlanStepShape>,
    /// Every settled step, in the order they settled.
    steps: Vec<PlanStepRecord>,
    /// `None` while a run is still in flight — the shape a process that died mid-plan leaves.
    outcome: Option<String>,
    failed_step: Option<String>,
    steps_succeeded: usize,
    steps_failed: usize,
    steps_skipped: usize,
    duration_ms: u64,
    reason: Option<String>,
}

/// One settled step of a plan run, surfaced in `mur trace show`.
struct PlanStepRecord {
    step_id: String,
    kind: String,
    status: String,
    attempts: u32,
    duration_ms: u64,
    error: Option<String>,
}

struct TraceMetrics {
    session_id: String,
    capsule_name: String,
    capsule_version: String,
    model: String,
    max_turns: Option<u32>,
    capabilities: Vec<String>,
    tools_declared: Vec<String>,
    containment_declared: Option<String>,
    containment_achieved: Option<String>,
    /// Who an unconfined session's commands ran as; `None` on a contained one.
    unconfined: Option<TraceUnconfined>,
    /// The effort and thinking in use and the keys `roster.yaml` set, when it set any.
    roster_inference: Option<String>,
    /// `effective_grants_sha256` of a light record; `None` on a full one.
    light_grants_sha256: Option<String>,
    /// Whether `session_start` says `trace_records: "on_failure"`: a full record that a `mur run`
    /// which succeeded would have removed.
    records_on_failure: bool,
    workdir_exec: Option<bool>,
    userns_grant: Option<String>,
    system_prompt_source: Option<String>,
    system_prompt_sha256: Option<String>,
    /// The `capsule:` header value, `trimmed, omitted: <names>`, when `session_start` says the
    /// `[Capsule]` block was not the standard one; `None` for a standard block or a trace without
    /// the key.
    capsule_trimmed: Option<String>,
    /// `session_end.exit_status`, or for a trace no `session_end` closed the sentence
    /// [`unended_status`] builds. Either carries a note naming a skipped torn final line.
    exit_status: String,
    /// `false` when no `session_end` closed the trace: `duration_ms` then spans its first and
    /// last lines, and every `total_*` is counted from the lines present rather than read from
    /// the ending.
    ending_recorded: bool,
    duration_ms: u64,
    total_turns: u32,
    total_input_tokens: u64,
    total_output_tokens: u64,
    /// What the session's spend meter was charged, read back from its lines: every `inference`
    /// line's [`InferenceEvent::charge`] plus every `inference_retry` line's `charged_tokens`.
    spend_tokens: u64,
    total_tool_calls: u32,
    tool_ok: u32,
    tool_error: u32,
    tool_latencies_ms: Vec<u64>,
    tool_call_records: Vec<ToolCallRecord>,
    redundant_calls: Vec<RedundantCallRecord>,
    inference_records: Vec<InferenceRecord>,
    /// Every retry, as its row reads, beside the turn it was made on.
    retries: Vec<(u32, String)>,
    /// One [`CallDeadlineEvent::row`] per `call_deadline` line, in trace order.
    call_deadlines: Vec<String>,
    provider_tokens: Option<ProviderTokens>,
    total_shell_calls: u32,
    shell_exit_codes: HashMap<i32, u32>,
    shell_latencies_ms: Vec<u64>,
    skill_ok: u32,
    skill_error: u32,
    skill_latencies_ms: Vec<u64>,
    skill_call_records: Vec<SkillCallRecord>,
    compaction: Option<CompactionRecord>,
    /// Every `compaction_declined` record, in file order. A decline leaves the session running
    /// over budget, so all of them are kept rather than just the last.
    compactions_declined: Vec<CompactionDeclinedRecord>,
    /// Every `tools_refreshed` record, in file order: each is a turn whose `tools` hash changed.
    tool_refreshes: Vec<ToolsRefreshedEvent>,
    /// Every `task_canceled` record, in file order — one per task a person stopped.
    cancels: Vec<CancelRecord>,
    /// Every `task_rejected` record, in file order — one per queued task the session refused.
    rejections: Vec<TaskRejectedEvent>,
    /// `formation_ended.formation_id`, when the session wound down because its formation ended.
    formation_ended: Option<String>,
    /// The `spawner_ended` record, when the session wound down because its spawner ended.
    spawner_ended: Option<SpawnerEndedEvent>,
    /// `session_start.deadline`.
    deadline: Option<SessionDeadline>,
    /// The `session_status`, `deadline_notice` and `deadline_reached` rows, in file order.
    deadline_rows: Vec<String>,
    /// One row per `background_command` record, in file order.
    background_rows: Vec<String>,
    /// [`ShellStalledEvent::show_rows`] per `shell_stalled` record, in file order.
    stalled_rows: Vec<Vec<String>>,
    /// `shell` and `shell_completed` records with `stopped: "stalled"`.
    stalled_stops: u32,
    /// Every `task_failed` record, in file order — one per failing attempt.
    failures: Vec<TaskFailedEvent>,
    /// Every `task_reopened` record, in file order — one per `on-task-end` reopen.
    reopens: Vec<ReopenRecord>,
    /// Every `task_continued` record, in file order — one per round of handed-off work.
    continuations: Vec<TaskContinuedEvent>,
    /// One row per `keep_working` record, in file order.
    keep_working_rows: Vec<String>,
    /// Agent-loop turns that stopped at the `inference.max_tokens` output cap.
    capped_turns: u32,
    /// One `kept working:` line per `task_end` carrying `keep_working`, in file order.
    kept_working: Vec<String>,
    /// One row per `done_check` record, in file order.
    done_check_rows: Vec<String>,
    /// One `done check:` line per `task_end` carrying `done_check`, in file order.
    done_checked: Vec<String>,
    /// Every `context_seed` record, in file order — one per seeded task.
    context_seeds: Vec<ContextSeedRecord>,
    /// Every `call_denied` record, in file order — one per call a policy hook refused.
    denials: Vec<DenialRecord>,
    /// Every `protected_path_denied` record, in file order — one per call the manifest's own
    /// `capabilities.filesystem.read_only` refused.
    protected_path_denials: Vec<ProtectedPathDenialRecord>,
    /// Every `hook_dispatch_error` record, in file order.
    hook_failures: Vec<HookFailureRecord>,
    /// The `harness_warning`, `harness_failed` and `harness_interrupt` lines of a
    /// `transport: process` run, in the order they were written, then one line per quota window
    /// name with its latest values, in the order the names were first reported.
    harness_lines: Vec<HarnessLine>,
    /// Every `retention` record, in file order — one per (store, reason) pair that removed
    /// anything at this session's launch.
    retentions: Vec<RetentionRecord>,
    /// One row per `record_check_failed` record, in file order.
    record_checks: Vec<String>,
    resource_lists: OutcomeCounts,
    resource_reads: OutcomeCounts,
    peer_mints: OutcomeCounts,
    peer_redeems: OutcomeCounts,
    peer_fetches: OutcomeCounts,
    /// Who sent each task `a2a_task_received` records, in file order.
    a2a_tasks_received: Vec<ReceivedFrom>,
    /// The peer URL of every `a2a_send`, in file order.
    a2a_sends: Vec<String>,
    /// `session_start.runtime_artifacts`, in file order.
    runtime_artifacts: Vec<RuntimeArtifactEntry>,
    /// Every `artifact_pulled` record, in file order.
    artifacts_pulled: Vec<ArtifactPulledEvent>,
    /// The session that spawned this one, and the delegation that created it. Both `None` for a
    /// capsule nobody delegated.
    spawned_by: Option<String>,
    spawned_by_delegation: Option<String>,
    /// `session_start.formation_id`: the formation this session is a member of, if any.
    formation_id: Option<String>,
    /// Every delegation this session made, in the order it started them.
    delegations: Vec<DelegationRecord>,
    /// Every `call-member` call this session made, in the order it made them.
    member_calls: Vec<MemberCallRecord>,
    /// Every plan run this trace records, in the order they started.
    plan_runs: Vec<PlanRunRecord>,
    /// Every `control_change`, in file order, joined to the `control_applied` that names it.
    control_changes: Vec<ControlChangeRecord>,
    /// `control_refused` records, counted by status.
    control_refusals: OutcomeCounts,
}

/// One accepted control change, and the turn that first used it when a `control_applied` says so.
struct ControlChangeRecord {
    change: ControlChangeEvent,
    applied_turn: Option<u32>,
}

/// One line for a control change: what changed and, for a setting whose `applied` turn is known,
/// the turn that first used it.
fn control_change_line(c: &ControlChangeEvent, applied: Option<Option<u32>>) -> String {
    // A driver choice is a name, printed bare; any other value as JSON.
    let value = |value: &Option<serde_json::Value>| match value {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "?".to_string(),
    };
    match (c.kind.as_str(), c.action.as_str()) {
        ("setting", _) => format!(
            "setting {}  {} \u{2192} {}{}{}",
            c.name,
            value(&c.previous),
            value(&c.value),
            match applied {
                Some(Some(turn)) => format!("  applied from turn {turn}"),
                Some(None) => "  not yet used by an inference call".to_string(),
                None => String::new(),
            },
            c.principal
                .as_deref()
                .map(|principal| format!("  by {principal}"))
                .unwrap_or_default()
        ),
        (_, "forget") => format!("secret {}  forgotten", c.name),
        _ => format!(
            "secret {}  set ({})",
            c.name,
            if c.replaced == Some(true) {
                "replaced"
            } else {
                "new"
            }
        ),
    }
}

/// One delegation this session made, as the two lines that record it join up.
///
/// Joined on the `dlg_` id, and never across files: a `delegation_start` with no terminal line is
/// a delegation this trace never saw end, and a terminal line with no start is one the daemon
/// refused. Both are rendered as what they are.
struct DelegationRecord {
    /// `None` only for a refusal, which named no delegation.
    delegation_id: Option<String>,
    capsule: String,
    version: String,
    child_session_id: Option<String>,
    /// The child's directory, relative to this capsule's accessible workdir. `None` for a
    /// delegation with no `delegation_start`.
    child_workdir: Option<String>,
    /// The child's records directory, where its own trace is, as the child reported it. `None`
    /// for a delegation with no `delegation_start`, or one that carries no `child_records_dir`.
    child_records_dir: Option<String>,
    /// `None` while a delegation is still in flight — the shape a parent that died mid-delegation
    /// leaves behind.
    outcome: Option<String>,
    reason: Option<String>,
}

/// One row of `mur trace show`'s Member calls section: the call id, the member, the callee's
/// task, and the status with its duration.
fn member_call_show_row(call: &MemberCallRecord) -> String {
    let status = match &call.status {
        Some(status) => format!(
            "{status} in {}{}",
            fmt_dur(call.duration_ms),
            if call.delivered {
                ""
            } else {
                ", not delivered"
            }
        ),
        None => "outstanding".to_string(),
    };
    let mut row = format!(
        "{}  {}  {}  {status}",
        call.call_id,
        call.member,
        call.member_task_id.as_deref().unwrap_or("(not started)")
    );
    if call.busy_offers > 0 {
        row.push_str(&format!("  {}", busy_note(call.busy_offers)));
    }
    if let Some(note) = no_answer_below_note(&call.no_answer_below) {
        row.push_str(&format!("  {note}"));
    }
    row
}

/// How a call row says its callee turned `offers` offers away busy.
fn busy_note(offers: u32) -> String {
    format!("busy ×{offers}")
}

/// One `retention` trace record, surfaced in `mur trace show`.
struct RetentionRecord {
    store: String,
    reason: String,
    removed: u32,
    targets: Vec<String>,
    messages_dropped: Option<u64>,
}

/// One `task_rejected` record's row under `mur trace show`'s `Rejected` section. A record
/// written without a `source` shows `source unknown`.
fn rejected_show_row(r: &TaskRejectedEvent) -> String {
    format!(
        "task_rejected  {}  {}  source {}",
        r.task_id,
        r.cause,
        r.source.as_deref().unwrap_or("unknown")
    )
}

/// `session_start.deadline` as the Session section's `deadline:` line.
fn session_deadline_line(d: &SessionDeadline) -> String {
    let notice = if d.notice_secs == 0 {
        "no notice".to_string()
    } else {
        format!("notice {}s before", d.notice_secs)
    };
    let inherited = if d.source.as_deref() == Some(INHERITED_SOURCE) {
        "inherited; "
    } else {
        ""
    };
    format!(
        "{}  ({inherited}{}s after mur run started; {notice})",
        d.at, d.secs
    )
}

/// A `session_status.status` member as a row reads it: a number with thousands separators, a
/// string as written, `-` for anything else.
fn status_value(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Number(n) => n.as_u64().map_or_else(|| n.to_string(), fmt_thousands),
        serde_json::Value::String(s) => s.clone(),
        _ => "-".to_string(),
    }
}

/// The Call settings section's rows: one per distinct caller, output cap and driver config, in
/// order of first appearance, over every `inference` record that names its settings, failed
/// calls included —
/// `<caller>  max_tokens <n>  driver_config <compact JSON | none>  <k> call[s]  turn[s] <a>[, <b>…]`.
/// The caller is `agent` for an agent-loop record and the record's `origin` otherwise. Empty when
/// no record names its settings: a `transport: process` session, or a trace from an older runtime.
fn call_settings_rows(records: &[InferenceRecord]) -> Vec<String> {
    let mut groups: Vec<(&str, &CallSettings, Vec<u32>)> = Vec::new();
    for record in records {
        let Some(settings) = &record.settings else {
            continue;
        };
        let caller = record.origin.as_deref().unwrap_or("agent");
        match groups
            .iter_mut()
            .find(|(c, s, _)| *c == caller && *s == settings)
        {
            Some((_, _, turns)) => turns.push(record.turn),
            None => groups.push((caller, settings, vec![record.turn])),
        }
    }
    groups
        .into_iter()
        .map(|(caller, settings, turns)| {
            let calls = match turns.len() {
                1 => "1 call".to_string(),
                n => format!("{n} calls"),
            };
            let mut distinct = turns;
            distinct.sort_unstable();
            distinct.dedup();
            let list = distinct
                .iter()
                .map(u32::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            let turns = match distinct.len() {
                1 => format!("turn {list}"),
                _ => format!("turns {list}"),
            };
            let config = settings
                .driver_config
                .as_ref()
                .map_or_else(|| "none".to_string(), |config| config.to_string());
            format!(
                "{caller}  max_tokens {}  driver_config {config}  {calls}  {turns}",
                settings.max_output_tokens
            )
        })
        .collect()
}

/// One `background_command` record's row:
/// `background_command <operation>  <work id>  <state>[  <artifact>][  exit <n>][  waited <secs>]`,
/// the artifact naming a code mode call's.
fn background_command_row(e: &BackgroundCommandEvent) -> String {
    let mut row = format!(
        "background_command {}  {}  {}",
        e.operation,
        fmt_id_short(&e.work_id, 12),
        e.state
    );
    if let Some(artifact) = &e.artifact {
        row.push_str(&format!("  {artifact}"));
    }
    if let Some(exit_code) = e.exit_code {
        row.push_str(&format!("  exit {exit_code}"));
    }
    if let Some(waited_ms) = e.waited_ms {
        row.push_str(&format!("  waited {}", fmt_dur(waited_ms)));
    }
    row
}

/// One `session_status` record's row: what the call returned, on one line.
fn session_status_row(status: &serde_json::Value) -> String {
    let deadline = &status["time"]["deadline"];
    let left = if deadline.is_object() {
        format!("{}s", status_value(&deadline["left_secs"]))
    } else {
        status_value(deadline)
    };
    let context = &status["context"];
    let context = if context.is_object() {
        format!(
            "{}/{} ({})",
            status_value(&context["used_tokens"]),
            status_value(&context["window_tokens"]),
            status_value(&context["measured_by"])
        )
    } else {
        status_value(context)
    };
    // Only a session under `lifecycle.done_check` reports an object here.
    let done_check = &status["done_check"];
    let done_check = if done_check.is_object() {
        format!(
            "  done_check {} used {} left",
            status_value(&done_check["used"]),
            status_value(&done_check["left"])
        )
    } else {
        String::new()
    };
    // Only a session under `lifecycle.keep_working` reports an object here.
    let keep_working = &status["keep_working"];
    let keep_working = if keep_working.is_object() {
        format!(
            "  keep_working {} used {} left",
            status_value(&keep_working["used"]),
            status_value(&keep_working["left"])
        )
    } else {
        String::new()
    };
    format!(
        "session_status  elapsed {}s  left {left}  turns {}/{}  context {context}  tokens in {} \
         out {}  spend {}/{}{keep_working}{done_check}",
        status_value(&status["time"]["elapsed_secs"]),
        status_value(&status["turns"]["used"]),
        status_value(&status["turns"]["cap"]),
        status_value(&status["tokens"]["input"]),
        status_value(&status["tokens"]["output"]),
        status_value(&status["spend"]["tokens"]),
        status_value(&status["spend"]["ceiling"]),
    )
}

/// The `deadline_notice` record's row.
fn deadline_notice_row(e: &DeadlineNoticeEvent) -> String {
    format!(
        "deadline_notice  {}  {}s left; the session ends at {}",
        e.tool_name, e.left_secs, e.deadline_at
    )
}

/// The `deadline_reached` record's row.
fn deadline_reached_row(e: &DeadlineReachedEvent) -> String {
    if e.inherited() {
        return format!(
            "deadline_reached  {}  the inherited deadline fell; this session wound down",
            e.deadline_at
        );
    }
    format!(
        "deadline_reached  {}  the --deadline of {}s fell; this session wound down",
        e.deadline_at, e.deadline_secs
    )
}

/// The `formation_ended` record's row under `mur trace show`'s `Formation ended` section.
fn formation_ended_show_row(formation_id: &str) -> String {
    format!("formation_ended  {formation_id}  the formation ended; this session wound down")
}

/// The `spawner_ended` record's row under `mur trace show`'s `Spawner ended` section, with `-`
/// for an absent lineage key.
fn spawner_ended_show_row(e: &SpawnerEndedEvent) -> String {
    format!(
        "spawner_ended  {}  {}  the session that delegated to this one ended; this session wound \
         down",
        e.spawned_by.as_deref().unwrap_or("-"),
        e.delegation_id.as_deref().unwrap_or("-")
    )
}

/// The Session block's line naming every runtime-origin artifact and the session that pulled
/// it, or `None` when the session staged none.
fn runtime_pins_line(pins: &[RuntimeArtifactEntry]) -> Option<String> {
    if pins.is_empty() {
        return None;
    }
    let pins: Vec<String> = pins
        .iter()
        .map(|pin| format!("{}@{} (pulled by {})", pin.name, pin.version, pin.session))
        .collect();
    Some(format!("{:<11} {}", "runtime pins:", pins.join(", ")))
}

/// One skill call's entry on its turn's row under `mur trace show`'s `Skill calls` section. A
/// runtime-origin skill's entry ends in its `origin/trust`; every other entry is unannotated.
fn skill_call_show_entry(rec: &SkillCallRecord) -> String {
    let icon = if rec.status == "ok" { "✓" } else { "✗" };
    let untrusted = rec
        .untrusted
        .as_deref()
        .map(|marker| format!(" {marker}"))
        .unwrap_or_default();
    format!(
        "{} {} {}{}",
        rec.skill_name,
        fmt_dur(rec.duration_ms),
        icon,
        untrusted
    )
}

/// One `artifact_pulled` record's row under `mur trace show`'s `Pulled at runtime` section.
fn artifact_pulled_show_row(e: &ArtifactPulledEvent) -> String {
    let from = e
        .fetched_from
        .as_deref()
        .map(|from| format!("  from {from}"))
        .unwrap_or_default();
    format!(
        "  {}@{}  {}  {}/{}{from}",
        e.name, e.version, e.runtime, e.origin, e.trust
    )
}

/// What a `task_canceled` record names, as `mur trace show` prints it. A detached shell command
/// keeps running after the cancel. A delegation is named as in flight rather than as running: a
/// current runtime's cancelled task ends it, and its terminal `delegation` record follows, while a
/// trace from an older runtime left it running.
fn cancel_residue(detached_work_ids: &[String], delegation_ids: &[String]) -> String {
    let mut named = Vec::new();
    if !detached_work_ids.is_empty() {
        named.push(format!("still running: {}", detached_work_ids.join(", ")));
    }
    if !delegation_ids.is_empty() {
        named.push(format!(
            "delegations in flight: {}",
            delegation_ids.join(", ")
        ));
    }
    if named.is_empty() {
        "nothing left running".to_string()
    } else {
        named.join("; ")
    }
}

/// One `task_canceled` trace record, surfaced in `mur trace show`.
struct CancelRecord {
    phase: String,
    /// Detached shell commands, which keep running after the cancel.
    detached_work_ids: Vec<String>,
    /// Delegations in flight when the task stopped.
    delegation_ids: Vec<String>,
}

/// One `task_reopened` trace record, surfaced in `mur trace show`.
struct ReopenRecord {
    reopen_number: u32,
    hook_name: String,
    reason: String,
    attempt_context: Option<String>,
    turns_remaining: Option<u32>,
}

impl ReopenRecord {
    /// What the next attempt starts from and how many turns it has, e.g. `continued, 7 turns
    /// left`, or `None` for a record that carries neither.
    fn next_attempt(&self) -> Option<String> {
        let turns = self.turns_remaining.map(|n| match n {
            1 => "1 turn left".to_string(),
            n => format!("{n} turns left"),
        });
        let parts: Vec<String> = self.attempt_context.iter().cloned().chain(turns).collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// One `call_denied` trace record, surfaced in `mur trace show`.
struct DenialRecord {
    turn: u32,
    event: String,
    hook_name: String,
    target: String,
    reason: String,
}

/// One `protected_path_denied` trace record, surfaced in `mur trace show`.
struct ProtectedPathDenialRecord {
    turn: u32,
    call: String,
    target: String,
    path: String,
    rule: String,
    signal: String,
}

impl TraceMetrics {
    fn tool_success_rate(&self) -> Option<f64> {
        if self.total_tool_calls == 0 {
            return None;
        }
        Some(100.0 * self.tool_ok as f64 / self.total_tool_calls as f64)
    }

    fn avg_tool_latency_ms(&self) -> Option<f64> {
        if self.tool_latencies_ms.is_empty() {
            return None;
        }
        Some(
            self.tool_latencies_ms.iter().sum::<u64>() as f64 / self.tool_latencies_ms.len() as f64,
        )
    }

    fn total_skill_calls(&self) -> u32 {
        self.skill_ok + self.skill_error
    }

    fn skill_success_rate(&self) -> Option<f64> {
        let total = self.total_skill_calls();
        if total == 0 {
            return None;
        }
        Some(100.0 * self.skill_ok as f64 / total as f64)
    }

    fn avg_skill_latency_ms(&self) -> Option<f64> {
        if self.skill_latencies_ms.is_empty() {
            return None;
        }
        Some(
            self.skill_latencies_ms.iter().sum::<u64>() as f64
                / self.skill_latencies_ms.len() as f64,
        )
    }

    fn avg_shell_latency_ms(&self) -> Option<f64> {
        if self.shell_latencies_ms.is_empty() {
            return None;
        }
        Some(
            self.shell_latencies_ms.iter().sum::<u64>() as f64
                / self.shell_latencies_ms.len() as f64,
        )
    }

    fn avg_input_per_turn(&self) -> Option<f64> {
        if self.total_turns == 0 {
            return None;
        }
        Some(self.total_input_tokens as f64 / self.total_turns as f64)
    }

    fn avg_output_per_turn(&self) -> Option<f64> {
        if self.total_turns == 0 {
            return None;
        }
        Some(self.total_output_tokens as f64 / self.total_turns as f64)
    }
}

struct TaskMetrics {
    task_id: String,
    exit_status: String,
    duration_ms: u64,
    turns: u32,
    input_tokens: u64,
    output_tokens: u64,
    reopen_count: u32,
    capped_turns: u32,
}

// ── Parsing ───────────────────────────────────────────────────────────────────

/// What a session's `trace.jsonl` says about the context its first task ran under, read no
/// further than the answer.
enum FirstTaskContext {
    /// The `context_id` of the first `task_start` carrying a non-empty one.
    Found(String),
    /// The trace ends with no `task_start` carrying a context id.
    NoTask,
    /// Line `line`, 1-based, does not parse, and no line before it answered.
    Torn {
        line: usize,
        error: serde_json::Error,
    },
}

/// Scan the trace at `path` for the session its first `session_start` records and the context its
/// first task ran under. The `Err` is the trace that could not be opened or read, absent included.
///
/// `mur run --resume` ([`trace_head`]) and `mur trace list` both read the context through this one
/// body; only `--resume` reads the session id.
fn scan_trace_head(path: &Path) -> std::io::Result<(Option<String>, FirstTaskContext)> {
    let file = fs::File::open(path)?;
    let mut session_id = None;

    // Read no further than the answer. The runtime appends one whole record per `write_all`
    // under `O_APPEND`, so a writer killed mid-write leaves a truncated *tail* and nothing
    // else — and a scan that has already found its `task_start` never reaches it. That
    // narrower appetite is this scan's alone: [`parse_trace_records`] takes the whole file as
    // its subject and a torn line there stays `E-TRC-001`.
    for (i, line) in BufReader::new(file).lines().enumerate() {
        let line = line?;
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let torn = |error| {
            Ok((
                session_id.clone(),
                FirstTaskContext::Torn { line: i + 1, error },
            ))
        };
        let record = match serde_json::from_str::<serde_json::Value>(line) {
            Ok(record) => record,
            Err(error) => return torn(error),
        };
        // Read off the line as JSON rather than as the typed record, so a `session_start` written
        // by hand or by another runtime still names its session.
        if record["event_type"] == "session_start" {
            if session_id.is_none() {
                session_id = record["session_id"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .map(str::to_string);
            }
            continue;
        }
        match serde_json::from_value::<TraceEvent>(record) {
            Ok(TraceEvent::TaskStart(task)) if !task.context_id.is_empty() => {
                return Ok((session_id, FirstTaskContext::Found(task.context_id)));
            }
            Ok(_) => {}
            Err(error) => return torn(error),
        }
    }

    Ok((session_id, FirstTaskContext::NoTask))
}

/// What `mur run --resume` reads off the head of a trace.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TraceHead {
    /// The first `session_start` line's `session_id`: the session the trace records, whatever its
    /// directory is called. `None` when no `session_start` comes before the first task.
    pub(crate) session_id: Option<String>,
    /// The context id the first task ran under. `None` means the trace holds no `task_start`
    /// carrying one — a session that never ran a task, or one written by a runtime that predates
    /// the key, which reaches `task_start.context_id` as the empty string.
    pub(crate) context_id: Option<String>,
}

/// The session `session_dir/trace.jsonl` records and the context its first task ran under.
///
/// `mur run --resume` turns a session address into the `--context` value it would otherwise have
/// been given by hand, and this is the lookup: `task_start` is where the runtime already records
/// the context, and `session_start` the session, so the resolution needs no new trace field and no
/// index, and a trace copied out of its records directory resolves the same as the original.
///
/// A line that is not JSON before the first task is `E-TRC-001`: there is nothing to weigh it
/// against, and no killed writer produces one there.
pub(crate) fn trace_head(session_dir: &Path) -> Result<TraceHead, CliError> {
    let path = session_dir.join("trace.jsonl");
    let (session_id, first_task) =
        scan_trace_head(&path).map_err(|e| trace_read_error(&path, &e))?;
    let context_id = match first_task {
        FirstTaskContext::Found(context_id) => Some(context_id),
        FirstTaskContext::NoTask => None,
        FirstTaskContext::Torn { line, error } => {
            return Err(CliError::new(
                E_TRC_001,
                format!("{}:{line}: {error}", path.display()),
            ))
        }
    };
    Ok(TraceHead {
        session_id,
        context_id,
    })
}

/// The diagnostic for a trace file that could not be opened or read.
///
/// Shared so that reaching the same file by different routes — streamed by
/// [`trace_head`], read whole by [`parse_trace_records`] — cannot report an absent or
/// unreadable trace two different ways.
fn trace_read_error(path: &Path, err: &std::io::Error) -> CliError {
    match err.kind() {
        std::io::ErrorKind::NotFound => CliError::new(
            E_IO_001,
            format!("trace file not found: {}", path.display()),
        ),
        _ => CliError::new(
            E_IO_003,
            format!("failed to read {}: {err}", path.display()),
        ),
    }
}

fn parse_trace_file(path: &Path) -> Result<Vec<TraceEvent>, CliError> {
    Ok(parse_trace_records(path)?
        .into_iter()
        .map(|record| record.event)
        .collect())
}

/// Parse every line into the event this build understands plus its place in the tree.
///
/// Tolerance and strictness are the file's contract: an unknown key on a known event type is
/// ignored, an unknown event type becomes [`TraceEvent::Unknown`], and a line that is not
/// valid JSON aborts with `E-TRC-001` naming `file:line`.
fn parse_trace_records(path: &Path) -> Result<Vec<TraceRecord>, CliError> {
    read_trace(path, false).map(|(records, _)| records)
}

/// [`parse_trace_records`], plus what the trace's first and last lines say, with one exception
/// to its strictness when `skip_torn_tail` is set: a final line that is not valid JSON — the
/// shape a writer killed mid-line leaves — is skipped and named in [`TraceTail::torn_line`]. A
/// malformed line anywhere before it is refused.
fn read_trace(
    path: &Path,
    skip_torn_tail: bool,
) -> Result<(Vec<TraceRecord>, TraceTail), CliError> {
    let content = fs::read_to_string(path).map_err(|e| trace_read_error(path, &e))?;
    let last_line = content
        .lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(i, _)| i)
        .last();

    let mut events = Vec::new();
    let mut tail = TraceTail::default();
    let mut last_read: Option<&str> = None;
    for (i, line) in content.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        match serde_json::from_str::<TraceEvent>(line) {
            // Identity is read in a second pass over the same line, so the event structs stay
            // payload-only rather than repeating three keys apiece. Every field defaults, so
            // this cannot fail where the event parse succeeded on an object.
            Ok(event) => {
                if last_read.is_none() {
                    tail.first_timestamp = serde_json::from_str::<EventStamp>(line)
                        .ok()
                        .and_then(|stamp| stamp.timestamp);
                }
                last_read = Some(line);
                events.push(TraceRecord {
                    identity: serde_json::from_str::<EventIdentity>(line).unwrap_or_default(),
                    event,
                });
            }
            // Only a line that is not JSON at all is torn: a whole object this build cannot
            // read as its event is a malformed line wherever it sits.
            Err(_)
                if skip_torn_tail
                    && Some(i) == last_line
                    && serde_json::from_str::<serde_json::Value>(line).is_err() =>
            {
                tail.torn_line = Some(i + 1);
            }
            Err(err) => {
                return Err(CliError::new(
                    E_TRC_001,
                    format!("{}:{}: {err}", path.display(), i + 1),
                ));
            }
        }
    }
    tail.last_event = last_read
        .and_then(|line| serde_json::from_str::<EventStamp>(line).ok())
        .and_then(|stamp| Some((stamp.event_type?, stamp.timestamp?)));

    Ok((events, tail))
}

/// Recognized field names (matched case-insensitively on the *field name* only)
/// under which a tool's `input` blob conventionally carries the resource it addresses.
/// This names *where the address lives*, not *which tool* is calling — every tool that
/// puts its target under one of these keys is handled identically.
const PATH_FIELD_NAMES: [&str; 5] = ["path", "file", "file_path", "filepath", "filename"];

/// Extract the addressed resource from a tool call's `input` blob for redundancy tracking.
///
/// This is an *identity* heuristic — unlike [`extract_input_summary`] (a display
/// heuristic that grabs the first string anywhere in the tree), this matches only
/// the specific top-level field names in [`PATH_FIELD_NAMES`], case-insensitively
/// on the key. Returns `None` when `input` is absent, is not a JSON object, or has
/// no recognized string-valued path field — such calls are skipped entirely for
/// redundancy purposes (neither flagged nor establishing tracking state).
fn extract_tracked_path(input: Option<&serde_json::Value>) -> Option<String> {
    let obj = input?.as_object()?;
    for field in PATH_FIELD_NAMES {
        for (key, value) in obj {
            if key.to_lowercase() == field {
                if let serde_json::Value::String(s) = value {
                    return Some(s.clone());
                }
            }
        }
    }
    None
}

/// Resolve which resource a call addressed, for redundancy tracking.
///
/// Precedence, in order:
/// 1. The tool's own declared `resource_id` (from `tool-result.metadata`), when present and
///    non-empty. Taken verbatim — opaque, never parsed, and `input` is not inspected at all.
///    This is how a tool whose resource is not a filesystem path (a symbol, a URI, a query)
///    gets detection: it declares what it addressed, in whatever scheme it uses.
/// 2. Otherwise, [`extract_tracked_path`]'s input-sniffing heuristic — a fallback that can
///    only recognize a handful of English path-like field names, kept so that every tool
///    written before `resource_id` existed behaves exactly as it did before.
///
/// An empty-string `resource_id` means "undeclared" and falls through to the fallback,
/// matching the convention `state_effect`/`continuation_id` already use. `None` means the
/// call is skipped for redundancy entirely — neither flagged nor establishing tracking state.
fn resolve_resource_identity(
    resource_id: Option<&str>,
    input: Option<&serde_json::Value>,
) -> Option<String> {
    match resource_id.filter(|id| !id.is_empty()) {
        Some(declared) => Some(declared.to_string()),
        None => extract_tracked_path(input),
    }
}

/// How a call affected the resource it addressed, as classified from the call's
/// self-declared `state_effect` metadata. The detector's entire tool-awareness lives in
/// [`StateEffect::classify`] — it maps a declared string to behavior and knows nothing
/// about any specific tool, operation, or use case.
#[derive(Clone, Copy, PartialEq, Eq)]
enum StateEffect {
    /// The call only observed the resource — a repeat against the same unchanged resource
    /// is redundant.
    Read,
    /// The call changed the resource — it invalidates any earlier read of that resource.
    Mutate,
    /// The tool declared nothing recognizable. Treated conservatively: like a mutate for
    /// invalidation (so an undeclared call is never assumed harmless), and never credited
    /// as a redundant read (so an undeclared tool gets no detection of its own, but also
    /// never produces a false positive).
    Unknown,
}

impl StateEffect {
    fn classify(declared: Option<&str>) -> Self {
        match declared {
            Some("read") => StateEffect::Read,
            Some("mutate") => StateEffect::Mutate,
            _ => StateEffect::Unknown,
        }
    }
}

/// The run a step or summary line belongs to: the most recent one opened under the same plan id.
///
/// A line naming a plan this trace holds no `plan_start` for opens a run of its own — a partial
/// trace still reports the steps it does hold rather than dropping them.
fn plan_run_mut<'a>(runs: &'a mut Vec<PlanRunRecord>, plan_id: &str) -> &'a mut PlanRunRecord {
    match runs.iter().rposition(|run| run.plan_id == plan_id) {
        Some(index) => &mut runs[index],
        None => {
            runs.push(PlanRunRecord {
                plan_id: plan_id.to_string(),
                step_count: 0,
                declared: Vec::new(),
                steps: Vec::new(),
                outcome: None,
                failed_step: None,
                steps_succeeded: 0,
                steps_failed: 0,
                steps_skipped: 0,
                duration_ms: 0,
                reason: None,
            });
            runs.last_mut().expect("just pushed")
        }
    }
}

/// `tail` is `Some` for `mur trace show`, which reads a trace no `session_end` closed — a session
/// killed outright, or ended before it could write one — from the lines it has. Every other
/// caller passes `None`, and such a trace fails `E-TRC-001`.
fn compute_metrics(
    path: &Path,
    events: Vec<TraceEvent>,
    tail: Option<&TraceTail>,
) -> Result<(TraceMetrics, Vec<TaskMetrics>), CliError> {
    let mut ss: Option<SessionStartEvent> = None;
    let mut se: Option<SessionEndEvent> = None;
    // Counted from the lines, for a trace whose `session_end` would otherwise carry them.
    let mut seen_turns = 0u32;
    let mut seen_input_tokens = 0u64;
    let mut seen_output_tokens = 0u64;
    let mut spend_tokens = 0u64;
    let mut seen_shell_calls = 0u32;
    let mut tool_ok = 0u32;
    let mut tool_error = 0u32;
    let mut tool_latencies: Vec<u64> = Vec::new();
    let mut tool_call_records: Vec<ToolCallRecord> = Vec::new();
    let mut redundant_calls: Vec<RedundantCallRecord> = Vec::new();
    // resource → the site of the most recent call that declared it *read* that resource;
    // invalidated when a later call declares it *mutated* (or is undeclared, treated
    // conservatively as a mutate) against the same resource. One map for both kinds of site: a
    // plan-driven run and an ad-hoc run are measured on one efficiency axis, not two.
    let mut resource_last_access: HashMap<String, CallSite> = HashMap::new();
    let mut inference_records: Vec<InferenceRecord> = Vec::new();
    let mut retries: Vec<(u32, String)> = Vec::new();
    let mut call_deadlines: Vec<String> = Vec::new();
    let mut provider_tokens: Option<ProviderTokens> = None;
    let mut shell_exit_codes: HashMap<i32, u32> = HashMap::new();
    let mut shell_latencies: Vec<u64> = Vec::new();
    let mut skill_ok = 0u32;
    let mut skill_error = 0u32;
    let mut skill_latencies: Vec<u64> = Vec::new();
    let mut skill_call_records: Vec<SkillCallRecord> = Vec::new();
    let mut compaction: Option<CompactionRecord> = None;
    let mut compactions_declined: Vec<CompactionDeclinedRecord> = Vec::new();
    let mut tool_refreshes: Vec<ToolsRefreshedEvent> = Vec::new();
    // Task ids seen on a `task_start`, so a `task_end` with no opening line is ignored rather
    // than counted as a task.
    let mut task_starts: HashSet<String> = HashSet::new();
    let mut task_metrics: Vec<TaskMetrics> = Vec::new();
    let mut cancels: Vec<CancelRecord> = Vec::new();
    let mut rejections: Vec<TaskRejectedEvent> = Vec::new();
    let mut formation_ended: Option<String> = None;
    let mut spawner_ended: Option<SpawnerEndedEvent> = None;
    let mut deadline_rows: Vec<String> = Vec::new();
    let mut background_rows: Vec<String> = Vec::new();
    let mut stalled_rows: Vec<Vec<String>> = Vec::new();
    let mut stalled_stops = 0u32;
    let mut failures: Vec<TaskFailedEvent> = Vec::new();
    let mut reopens: Vec<ReopenRecord> = Vec::new();
    let mut continuations: Vec<TaskContinuedEvent> = Vec::new();
    let mut keep_working_rows: Vec<String> = Vec::new();
    let mut kept_working: Vec<String> = Vec::new();
    let mut capped_turns = 0u32;
    let mut done_check_rows: Vec<String> = Vec::new();
    let mut done_checked: Vec<String> = Vec::new();
    let mut context_seeds: Vec<ContextSeedRecord> = Vec::new();
    let mut denials: Vec<DenialRecord> = Vec::new();
    let mut protected_path_denials: Vec<ProtectedPathDenialRecord> = Vec::new();
    let mut hook_failures: Vec<HookFailureRecord> = Vec::new();
    let mut harness_lines: Vec<HarnessLine> = Vec::new();
    let mut quota_windows: Vec<HarnessQuotaWindow> = Vec::new();
    let mut retentions: Vec<RetentionRecord> = Vec::new();
    let mut record_checks: Vec<String> = Vec::new();
    let mut resource_lists = OutcomeCounts::new();
    let mut resource_reads = OutcomeCounts::new();
    let mut peer_mints = OutcomeCounts::new();
    let mut peer_redeems = OutcomeCounts::new();
    let mut peer_fetches = OutcomeCounts::new();
    let mut a2a_tasks_received: Vec<ReceivedFrom> = Vec::new();
    let mut a2a_sends: Vec<String> = Vec::new();
    let mut artifacts_pulled: Vec<ArtifactPulledEvent> = Vec::new();
    let mut delegations: Vec<DelegationRecord> = Vec::new();
    let mut member_calls: Vec<MemberCallRecord> = Vec::new();
    let mut plan_runs: Vec<PlanRunRecord> = Vec::new();
    let mut control_changes: Vec<ControlChangeRecord> = Vec::new();
    let mut control_refusals = OutcomeCounts::new();

    for event in events {
        match event {
            TraceEvent::SessionStart(e) => ss = Some(e),
            TraceEvent::Inference(e) => {
                spend_tokens = spend_tokens.saturating_add(e.charge());
                // Summed over every record that reported them, a hook's `run-inference`
                // included: these are what the provider billed the session for.
                if e.input_tokens_actual.is_some()
                    || e.output_tokens_actual.is_some()
                    || e.cached_tokens.is_some()
                    || e.cache_write_tokens.is_some()
                    || e.thinking_tokens.is_some()
                {
                    provider_tokens
                        .get_or_insert_with(ProviderTokens::default)
                        .add(&e);
                }
                // A failed call that counts toward nothing carries neither token key.
                if e.decision != "error" || e.input_tokens.is_some() || e.output_tokens.is_some() {
                    seen_turns += 1;
                    seen_input_tokens += e.input_tokens.unwrap_or(0);
                    seen_output_tokens += e.output_tokens.unwrap_or(0);
                }
                // Read from the turns themselves rather than `task_end.capped_turns`, so a trace
                // written before that field existed counts its capped turns too.
                if e.origin.is_none() && e.stop_reason.as_deref() == Some(MAX_TOKENS_STOP_REASON) {
                    capped_turns += 1;
                }
                inference_records.push(InferenceRecord::from_event(e));
            }
            TraceEvent::ToolCall(e) => {
                tool_latencies.push(e.duration_ms);
                if e.status == "ok" {
                    tool_ok += 1;
                } else {
                    tool_error += 1;
                }
                // Redundant-call tracking, driven entirely by what each call declares about
                // itself — no tool or operation is recognized by name. `resource_id` says
                // *what* was addressed (falling back to sniffing a path out of the input for
                // tools that declare nothing), `state_effect` says *how*. Reads against a
                // resource share one history keyed by that identity; a mutate (or an
                // undeclared effect, treated conservatively as a mutate) invalidates it.
                if let Some(resource) =
                    resolve_resource_identity(e.resource_id.as_deref(), e.input.as_ref())
                {
                    match StateEffect::classify(e.state_effect.as_deref()) {
                        StateEffect::Read => {
                            if let Some(prior) = resource_last_access.get(&resource) {
                                redundant_calls.push(RedundantCallRecord {
                                    site: CallSite::Turn(e.turn),
                                    tool_name: Some(e.tool_name.clone()),
                                    resource_id: resource.clone(),
                                    prior: prior.clone(),
                                });
                            }
                            resource_last_access.insert(resource, CallSite::Turn(e.turn));
                        }
                        StateEffect::Mutate | StateEffect::Unknown => {
                            resource_last_access.remove(&resource);
                        }
                    }
                }
                let code_mode =
                    (e.origin.as_deref() == Some(CODE_MODE_ORIGIN)).then_some(CodeModeCall {
                        repl_call_id: e.repl_call_id,
                        refusal: e.refusal,
                    });
                tool_call_records.push(ToolCallRecord {
                    turn: e.turn,
                    tool_name: e.tool_name,
                    input: e.input,
                    status: e.status,
                    duration_ms: e.duration_ms,
                    tool_call_id: e.tool_call_id,
                    code_mode,
                });
            }
            TraceEvent::SkillCall(e) => {
                skill_latencies.push(e.duration_ms);
                if e.status == "ok" {
                    skill_ok += 1;
                } else {
                    skill_error += 1;
                }
                skill_call_records.push(SkillCallRecord {
                    turn: e.turn,
                    untrusted: e.untrusted_marker(),
                    skill_name: e.skill_name,
                    status: e.status,
                    duration_ms: e.duration_ms,
                });
            }
            TraceEvent::Shell(e) => {
                seen_shell_calls += 1;
                shell_latencies.push(e.duration_ms);
                *shell_exit_codes.entry(e.exit_code).or_insert(0) += 1;
                stalled_stops += u32::from(e.stopped.as_deref() == Some("stalled"));
            }
            // A demoted command's exit code and duration exist only on its completion, so that
            // is where its latency and exit code are counted — once, as a foreground command is
            // counted once from its own `shell` record. A command abandoned at session end, and
            // one a later resume found unaccounted for, contribute neither, because neither ever
            // produced either.
            TraceEvent::ShellCompleted(e) => {
                shell_latencies.push(e.duration_ms);
                *shell_exit_codes.entry(e.exit_code).or_insert(0) += 1;
                stalled_stops += u32::from(e.stopped.as_deref() == Some("stalled"));
            }
            TraceEvent::ShellDetached(_) => seen_shell_calls += 1,
            TraceEvent::ShellAbandoned(_) | TraceEvent::ShellLost(_) => {}
            // The effect journal: `steps` renders it; the summary counts each call once, from
            // its outcome line.
            TraceEvent::EffectStarted(_) | TraceEvent::EffectsUnfinished(_) => {}
            TraceEvent::BackgroundCommand(e) => background_rows.push(background_command_row(&e)),
            TraceEvent::ShellStalled(e) => stalled_rows.push(e.show_rows()),
            TraceEvent::Compaction(e) => {
                compaction = Some(CompactionRecord {
                    turn: e.turn,
                    tokens_before: e.tokens_before,
                    tokens_after: e.tokens_after,
                });
            }
            TraceEvent::CompactionDeclined(e) => {
                compactions_declined.push(CompactionDeclinedRecord {
                    turn: e.turn,
                    tokens: e.tokens,
                    reason: e.reason,
                });
            }
            TraceEvent::SessionEnd(e) => se = Some(e),
            TraceEvent::TaskStart(e) => {
                task_starts.insert(e.task_id.clone());
            }
            TraceEvent::TaskEnd(e) => {
                if let Some(keep_working) = &e.keep_working {
                    kept_working.push(keep_working.line());
                }
                if let Some(done_check) = &e.done_check {
                    done_checked.push(done_check.line());
                }
                if task_starts.remove(&e.task_id) {
                    task_metrics.push(TaskMetrics {
                        task_id: e.task_id,
                        exit_status: e.exit_status,
                        duration_ms: e.duration_ms,
                        turns: e.turns,
                        input_tokens: e.input_tokens,
                        output_tokens: e.output_tokens,
                        reopen_count: e.reopen_count,
                        capped_turns: e.capped_turns,
                    });
                }
            }
            TraceEvent::TaskCanceled(e) => {
                cancels.push(CancelRecord {
                    phase: e.phase,
                    detached_work_ids: e.detached_work_ids,
                    delegation_ids: e.delegation_ids,
                });
            }
            TraceEvent::TaskRejected(e) => rejections.push(e),
            TraceEvent::FormationEnded(e) => formation_ended = Some(e.formation_id),
            TraceEvent::SpawnerEnded(e) => spawner_ended = Some(e),
            TraceEvent::SessionStatus(e) => deadline_rows.push(session_status_row(&e.status)),
            TraceEvent::DeadlineNotice(e) => deadline_rows.push(deadline_notice_row(&e)),
            TraceEvent::DeadlineReached(e) => deadline_rows.push(deadline_reached_row(&e)),
            TraceEvent::TaskFailed(e) => failures.push(e),
            TraceEvent::TaskReopened(e) => {
                reopens.push(ReopenRecord {
                    reopen_number: e.reopen_number,
                    hook_name: e.hook_name,
                    reason: e.reason,
                    attempt_context: e.attempt_context,
                    turns_remaining: e.turns_remaining,
                });
            }
            TraceEvent::TaskContinued(e) => continuations.push(e),
            TraceEvent::KeepWorking(e) => {
                keep_working_rows.push(format!("keep working: {}", e.detail()));
            }
            TraceEvent::DoneCheck(e) => {
                done_check_rows.push(format!("done check {}", e.detail()));
            }
            TraceEvent::ContextSeed(e) => {
                context_seeds.push(ContextSeedRecord {
                    hook_name: e.hook_name,
                    tokens: e.tokens,
                    proposed_tokens: e.proposed_tokens,
                    budget_tokens: e.budget_tokens,
                    outcome: e.outcome,
                    reason: e.reason,
                    message_ids: e.message_ids,
                });
            }
            TraceEvent::CallDenied(e) => {
                denials.push(DenialRecord {
                    turn: e.turn,
                    event: e.event,
                    hook_name: e.hook_name,
                    target: e.target,
                    reason: e.reason,
                });
            }
            TraceEvent::ProtectedPathDenied(e) => {
                protected_path_denials.push(ProtectedPathDenialRecord {
                    turn: e.turn,
                    call: e.call,
                    target: e.target,
                    path: e.path,
                    rule: e.rule,
                    signal: e.signal,
                });
            }
            TraceEvent::HookDispatchError(e) => {
                hook_failures.push(HookFailureRecord {
                    hook_name: e.hook_name,
                    event: e.event,
                    arm: e.arm,
                });
            }
            TraceEvent::HarnessWarning(e) => {
                harness_lines.push(HarnessLine(format!("warning {}: {}", e.code, e.message)));
            }
            TraceEvent::HarnessFailed(e) => {
                harness_lines.push(HarnessLine(format!(
                    "harness failed ({}): {}",
                    e.kind, e.message
                )));
            }
            TraceEvent::HarnessInterrupt(e) => {
                let outcome = if e.delivered {
                    format!("sent, {}ms grace", e.grace_ms)
                } else {
                    "not sent; harness killed at once".to_string()
                };
                harness_lines.push(HarnessLine(format!("interrupt {}: {outcome}", e.method)));
            }
            TraceEvent::HarnessQuota(e) => {
                for window in e.windows {
                    match quota_windows
                        .iter_mut()
                        .find(|held| held.name == window.name)
                    {
                        Some(held) => *held = window,
                        None => quota_windows.push(window),
                    }
                }
            }
            TraceEvent::RecordCheckFailed(e) => {
                record_checks.push(format!("record_check_failed  {}", e.row()));
            }
            TraceEvent::Retention(e) => {
                retentions.push(RetentionRecord {
                    store: e.store,
                    reason: e.reason,
                    removed: e.removed,
                    targets: e.targets,
                    messages_dropped: e.messages_dropped,
                });
            }
            TraceEvent::ResourceList(e) => *resource_lists.entry(e.outcome).or_insert(0) += 1,
            TraceEvent::ResourceRead(e) => *resource_reads.entry(e.outcome).or_insert(0) += 1,
            TraceEvent::PeerHandleMint(e) => *peer_mints.entry(e.outcome).or_insert(0) += 1,
            TraceEvent::PeerHandleRedeem(e) => *peer_redeems.entry(e.outcome).or_insert(0) += 1,
            TraceEvent::PeerFileFetch(e) => *peer_fetches.entry(e.outcome).or_insert(0) += 1,
            TraceEvent::A2aTaskReceived(e) => a2a_tasks_received.push(e.sender()),
            TraceEvent::A2aSend(e) => a2a_sends.push(e.peer_url),
            TraceEvent::ArtifactPulled(e) => artifacts_pulled.push(e),
            TraceEvent::DelegationStart(e) => delegations.push(DelegationRecord {
                delegation_id: Some(e.delegation_id),
                capsule: e.capsule,
                version: e.version,
                child_session_id: Some(e.child_session_id),
                child_workdir: Some(e.child_workdir),
                child_records_dir: e.child_records_dir,
                outcome: None,
                reason: None,
            }),
            TraceEvent::Delegation(e) => {
                // The terminal line closes the row its `delegation_start` opened. A refusal names
                // no id and closes nothing, so it becomes a row of its own.
                let opened = e.delegation_id.as_ref().and_then(|id| {
                    delegations.iter_mut().find(|record| {
                        record.outcome.is_none() && record.delegation_id.as_deref() == Some(id)
                    })
                });
                match opened {
                    Some(record) => {
                        record.outcome = Some(e.outcome);
                        record.reason = e.reason;
                    }
                    None => delegations.push(DelegationRecord {
                        delegation_id: e.delegation_id,
                        capsule: e.capsule,
                        version: e.version,
                        child_session_id: e.child_session_id,
                        child_workdir: None,
                        child_records_dir: None,
                        outcome: Some(e.outcome),
                        reason: e.reason,
                    }),
                }
            }
            TraceEvent::MemberCallBusy(e) => fold_member_call_busy(&mut member_calls, e),
            TraceEvent::MemberCallStart(e) => fold_member_call_start(&mut member_calls, e),
            TraceEvent::MemberCall(e) => fold_member_call(&mut member_calls, e),
            // Joined with the callee's side in the Formation section, which reads the trace itself.
            TraceEvent::MemberRequest(_) => {}
            TraceEvent::NetworkRequest(_) => {}
            TraceEvent::PlanStart(e) => plan_runs.push(PlanRunRecord {
                plan_id: e.plan_id,
                step_count: e.step_count,
                declared: e.steps,
                steps: Vec::new(),
                outcome: None,
                failed_step: None,
                steps_succeeded: 0,
                steps_failed: 0,
                steps_skipped: 0,
                duration_ms: 0,
                reason: None,
            }),
            // The dispatch line carries nothing the terminal line does not; it exists so
            // `mur trace steps` can show when a step was handed to a worker and what it waited on.
            TraceEvent::PlanStepStart(_) => {}
            // Rendered by `mur trace steps` under its turn; the accompanying failed `tool_call`
            // is what this summary counts.
            TraceEvent::ToolInputRefused(_) => {}
            TraceEvent::PlanStep(e) => {
                // A plan step's declared read shares the agent loop's resource history, on the
                // same terms and through the same resolver. Only a step that succeeded took part:
                // one that failed or was skipped observed nothing.
                if e.status == "success" {
                    if let Some(resource) =
                        resolve_resource_identity(e.resource_id.as_deref(), e.input.as_ref())
                    {
                        let site = CallSite::PlanStep {
                            plan_id: e.plan_id.clone(),
                            step_id: e.step_id.clone(),
                        };
                        match StateEffect::classify(e.state_effect.as_deref()) {
                            StateEffect::Read => {
                                if let Some(prior) = resource_last_access.get(&resource) {
                                    redundant_calls.push(RedundantCallRecord {
                                        site: site.clone(),
                                        tool_name: None,
                                        resource_id: resource.clone(),
                                        prior: prior.clone(),
                                    });
                                }
                                resource_last_access.insert(resource, site);
                            }
                            StateEffect::Mutate | StateEffect::Unknown => {
                                resource_last_access.remove(&resource);
                            }
                        }
                    }
                }
                plan_run_mut(&mut plan_runs, &e.plan_id)
                    .steps
                    .push(PlanStepRecord {
                        step_id: e.step_id,
                        kind: e.kind,
                        status: e.status,
                        attempts: e.attempts,
                        duration_ms: e.duration_ms,
                        error: e.error,
                    });
            }
            TraceEvent::PlanEnd(e) => {
                let run = plan_run_mut(&mut plan_runs, &e.plan_id);
                run.outcome = Some(e.outcome);
                run.failed_step = e.failed_step;
                run.steps_succeeded = e.steps_succeeded;
                run.steps_failed = e.steps_failed;
                run.steps_skipped = e.steps_skipped;
                run.duration_ms = e.duration_ms;
                run.reason = e.reason;
                if run.step_count == 0 {
                    run.step_count = e.steps_total;
                }
            }
            // Rendered in the step list; the summary has no spend section.
            TraceEvent::SpendCeilingReached(_) => {}
            TraceEvent::InferenceRetry(e) => {
                spend_tokens = spend_tokens.saturating_add(e.charged_tokens);
                retries.push((e.turn, e.row()));
            }
            TraceEvent::CallDeadline(e) => call_deadlines.push(e.row()),
            TraceEvent::ControlChange(change) => control_changes.push(ControlChangeRecord {
                change,
                applied_turn: None,
            }),
            TraceEvent::ControlApplied(applied) => {
                if let Some(record) = control_changes
                    .iter_mut()
                    .find(|record| record.change.event_id == applied.change_id)
                {
                    record.applied_turn = Some(applied.turn);
                }
            }
            TraceEvent::ToolsRefreshed(refresh) => tool_refreshes.push(refresh),
            TraceEvent::ControlRefused(refused) => {
                *control_refusals
                    .entry(format!("HTTP {}", refused.status))
                    .or_insert(0) += 1;
            }
            TraceEvent::CodeModeInstanceStart(_)
            | TraceEvent::CodeModeInstanceEnd(_)
            | TraceEvent::CodeModeDetach(_) => {}
            TraceEvent::Unknown => {}
        }
    }

    let ss = ss.ok_or_else(|| {
        CliError::new(
            E_TRC_001,
            format!("{}: no session_start event found", path.display()),
        )
    })?;
    let ending_recorded = se.is_some();
    let se = match (se, tail) {
        (Some(se), _) => se,
        (None, Some(tail)) => SessionEndEvent {
            total_turns: seen_turns,
            total_input_tokens: seen_input_tokens,
            total_output_tokens: seen_output_tokens,
            total_tool_calls: tool_ok + tool_error,
            total_shell_calls: seen_shell_calls,
            duration_ms: match (tail.first_timestamp, &tail.last_event) {
                (Some(first), Some((_, last))) => last.saturating_sub(first),
                _ => 0,
            },
            exit_status: unended_status(tail),
        },
        (None, None) => {
            // A member killed before it could write its ending is still findable through its
            // formation, which is the one place the rest of what it was part of is listed.
            let formation = match &ss.formation_id {
                Some(id) => format!(
                    "; this session is a member of formation {id} — `mur trace show {id}` lists the formation"
                ),
                None => String::new(),
            };
            return Err(CliError::new(
                E_TRC_001,
                format!("{}: no session_end event found{formation}", path.display()),
            ));
        }
    };
    let exit_status = match tail.and_then(|tail| tail.torn_line) {
        Some(line) if ending_recorded => format!("{} ({})", se.exit_status, torn_line_note(line)),
        _ => se.exit_status,
    };
    harness_lines.extend(
        quota_windows
            .iter()
            .map(|window| HarnessLine(window.line())),
    );

    Ok((
        TraceMetrics {
            session_id: ss.session_id,
            capsule_name: ss.capsule_name,
            capsule_version: ss.capsule_version,
            model: ss.model,
            max_turns: ss.max_turns,
            capabilities: ss.capabilities,
            tools_declared: ss.tools_declared,
            containment_declared: ss.containment_declared,
            containment_achieved: ss.containment_achieved,
            roster_inference: ss
                .effective_grants
                .as_ref()
                .and_then(|grants| grants.inference.as_ref())
                .and_then(TraceInference::roster_line),
            unconfined: match ss.effective_grants {
                Some(grants) => grants.unconfined,
                None => ss.unconfined,
            },
            light_grants_sha256: match ss.trace_records.as_deref() {
                Some("light") => Some(ss.effective_grants_sha256.unwrap_or_default()),
                _ => None,
            },
            records_on_failure: ss.trace_records.as_deref() == Some("on_failure"),
            workdir_exec: ss.workdir_exec,
            userns_grant: ss.userns_grant,
            system_prompt_source: ss.system_prompt_source,
            system_prompt_sha256: ss.system_prompt_sha256,
            capsule_trimmed: ss
                .capsule_block
                .filter(|block| !block.standard)
                .map(|block| format!("trimmed, omitted: {}", block.omitted.join(", "))),
            exit_status,
            ending_recorded,
            duration_ms: se.duration_ms,
            total_turns: se.total_turns,
            total_input_tokens: se.total_input_tokens,
            total_output_tokens: se.total_output_tokens,
            spend_tokens,
            total_tool_calls: se.total_tool_calls,
            tool_ok,
            tool_error,
            tool_latencies_ms: tool_latencies,
            tool_call_records,
            redundant_calls,
            inference_records,
            retries,
            call_deadlines,
            provider_tokens,
            total_shell_calls: se.total_shell_calls,
            shell_exit_codes,
            shell_latencies_ms: shell_latencies,
            skill_ok,
            skill_error,
            skill_latencies_ms: skill_latencies,
            skill_call_records,
            compaction,
            compactions_declined,
            tool_refreshes,
            cancels,
            rejections,
            formation_ended,
            spawner_ended,
            deadline: ss.deadline,
            deadline_rows,
            background_rows,
            stalled_rows,
            stalled_stops,
            failures,
            reopens,
            continuations,
            keep_working_rows,
            kept_working,
            capped_turns,
            done_check_rows,
            done_checked,
            context_seeds,
            denials,
            protected_path_denials,
            hook_failures,
            harness_lines,
            retentions,
            record_checks,
            resource_lists,
            resource_reads,
            peer_mints,
            peer_redeems,
            peer_fetches,
            a2a_tasks_received,
            a2a_sends,
            runtime_artifacts: ss.runtime_artifacts,
            artifacts_pulled,
            spawned_by: ss.spawned_by,
            spawned_by_delegation: ss.delegation_id,
            formation_id: ss.formation_id,
            delegations,
            member_calls,
            plan_runs,
            control_changes,
            control_refusals,
        },
        task_metrics,
    ))
}

fn load_metrics(path: &Path) -> Result<(TraceMetrics, Vec<TaskMetrics>), CliError> {
    let events = parse_trace_file(path)?;
    if events.is_empty() {
        return Err(CliError::new(
            E_TRC_001,
            format!(
                "{}: trace file is empty (incomplete or zero-event session)",
                path.display()
            ),
        ));
    }
    compute_metrics(path, events, None)
}

/// What `mur eval run` keeps of one session's trace in its eval-run record.
pub(super) struct EvalTraceSummary {
    pub(super) turns: u32,
    /// The provider's own counts where every turn's driver reported them, the session's totals
    /// otherwise.
    pub(super) input_tokens: u64,
    pub(super) output_tokens: u64,
    /// `None` when no turn's driver reported the count.
    pub(super) cached_tokens: Option<u64>,
    pub(super) cache_write_tokens: Option<u64>,
    /// The tokens the session's spend meter was charged, as `inference.max_session_tokens`
    /// counts them, read back from the trace's lines.
    pub(super) spend_tokens: u64,
    /// The sum of every `task_end.duration_ms`: the agent's own time, without staging or teardown.
    pub(super) agent_ms: u64,
    pub(super) exit_status: String,
}

/// [`EvalTraceSummary`] of the trace at `path`, read as `mur trace show` reads it, so a session
/// killed before its `session_end` still reports what it did.
pub(super) fn eval_trace_summary(path: &Path) -> Result<EvalTraceSummary, CliError> {
    let (metrics, tasks) = load_metrics_for_show(path)?;
    let provider = metrics.provider_tokens.as_ref();
    Ok(EvalTraceSummary {
        turns: metrics.total_turns,
        input_tokens: provider
            .and_then(|tokens| tokens.input)
            .unwrap_or(metrics.total_input_tokens),
        output_tokens: provider
            .and_then(|tokens| tokens.output)
            .unwrap_or(metrics.total_output_tokens),
        cached_tokens: provider.and_then(|tokens| tokens.cached),
        cache_write_tokens: provider.and_then(|tokens| tokens.cache_write),
        spend_tokens: metrics.spend_tokens,
        agent_ms: tasks.iter().map(|task| task.duration_ms).sum(),
        exit_status: metrics.exit_status,
    })
}

/// [`load_metrics`] for `mur trace show`, which also reads a trace no `session_end` closed and
/// one whose final line is torn: a session killed outright leaves its trace that way, and it is
/// the one trace that says what that session was doing. `mur trace diff` and the multi-session
/// report compare totals, so they refuse such a trace through [`load_metrics`].
fn load_metrics_for_show(path: &Path) -> Result<(TraceMetrics, Vec<TaskMetrics>), CliError> {
    let (records, tail) = read_trace(path, true)?;
    if records.is_empty() {
        return Err(CliError::new(
            E_TRC_001,
            format!(
                "{}: trace file is empty (incomplete or zero-event session)",
                path.display()
            ),
        ));
    }
    let events = records.into_iter().map(|record| record.event).collect();
    compute_metrics(path, events, Some(&tail))
}

/// The `status:` of a trace no `session_end` closed: that it ended without one, and the last
/// event it did record.
fn unended_status(tail: &TraceTail) -> String {
    let last = match &tail.last_event {
        Some((event_type, timestamp)) => {
            format!(
                "last event: {event_type} at {}",
                fmt_timestamp_ms(*timestamp)
            )
        }
        None => "no event carries a timestamp".to_string(),
    };
    match tail.torn_line {
        Some(line) => format!(
            "ended without a session_end ({last}; {})",
            torn_line_note(line)
        ),
        None => format!("ended without a session_end ({last})"),
    }
}

fn torn_line_note(line: usize) -> String {
    format!("line {line}, the last, is not valid JSON and was skipped")
}

/// Unix milliseconds as RFC 3339 UTC, to the second.
fn fmt_timestamp_secs(timestamp: u64) -> String {
    i64::try_from(timestamp)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|| format!("{timestamp} ms"))
}

/// Unix milliseconds as RFC 3339 UTC, to the millisecond.
fn fmt_timestamp_ms(timestamp: u64) -> String {
    i64::try_from(timestamp)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_else(|| format!("{timestamp} ms"))
}

// ── Session resolution ────────────────────────────────────────────────────────

/// `trace.jsonl` addressing: the shared vocabulary, this command's diagnostic code, and the
/// argument a failure should name.
fn trace_query(label: Option<&str>) -> SessionQuery<'_> {
    SessionQuery {
        record_file: "trace.jsonl",
        code: E_TRC_002,
        label,
    }
}

/// The `trace.jsonl` a session address names, or the most recent session's when none is given.
pub(crate) fn resolve_session(
    session: Option<String>,
    workdir: &Path,
) -> Result<PathBuf, CliError> {
    session_address::resolve(session.as_deref(), workdir, &trace_query(None))
}

/// The session directory an address names, under `workdir`.
///
/// The whole `mur trace diff` address vocabulary — a full `ses_` id, a 4+-character
/// case-insensitive suffix, an `@N` ordinal, a literal path — resolved by exactly the resolver
/// `diff` uses, so `mur run --resume` and `mur trace diff` can never disagree about what an
/// address names or how an unresolvable one reads. `label` prefixes the `E-TRC-002` message with
/// the flag the operator wrote.
pub(crate) fn resolve_session_dir(
    arg: &str,
    workdir: &Path,
    label: &str,
) -> Result<PathBuf, CliError> {
    let resolved = resolve_diff_arg(arg, workdir, label)?;
    // Every non-literal address resolves to `<session dir>/trace.jsonl`; the literal-path form
    // passes through whatever was written, which is a session directory as often as it is the
    // file inside it.
    if resolved.is_dir() {
        return Ok(resolved);
    }
    resolved
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| CliError::new(E_TRC_002, format!("{label}: '{arg}' names no session")))
}

/// One side of a `mur trace diff`, with `label` naming which side when it will not resolve.
fn resolve_diff_arg(arg: &str, workdir: &Path, label: &str) -> Result<PathBuf, CliError> {
    session_address::resolve(Some(arg), workdir, &trace_query(Some(label)))
}

// ── Report helpers ────────────────────────────────────────────────────────────

fn parse_since(s: &str) -> Result<u64, CliError> {
    let (n_str, multiplier) = if let Some(n) = s.strip_suffix('m') {
        (n, 60_000u64)
    } else if let Some(n) = s.strip_suffix('h') {
        (n, 3_600_000u64)
    } else if let Some(n) = s.strip_suffix('d') {
        (n, 86_400_000u64)
    } else {
        return Err(CliError::new(
            E_TRC_002,
            format!(
                "unrecognised --since format '{}' — expected <N>m, <N>h, or <N>d",
                s
            ),
        ));
    };
    let n: u64 = n_str.parse().map_err(|_| {
        CliError::new(
            E_TRC_002,
            format!(
                "unrecognised --since format '{}' — expected <N>m, <N>h, or <N>d",
                s
            ),
        )
    })?;
    Ok(n * multiplier)
}

// ── Formatting helpers ────────────────────────────────────────────────────────

fn fmt_thousands(n: u64) -> String {
    let s = n.to_string();
    let mut result = String::new();
    for (i, c) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            result.push(',');
        }
        result.push(c);
    }
    result.chars().rev().collect()
}

/// The Turns section's `continued:` line: how many continuations delivered handed-off work's
/// outcomes, and how many of each kind they delivered. `None` when none did.
fn continued_line(continuations: &[TaskContinuedEvent]) -> Option<String> {
    if continuations.is_empty() {
        return None;
    }
    let answers: usize = continuations.iter().map(|c| c.member_calls.len()).sum();
    let outcomes: usize = continuations.iter().map(|c| c.delegations.len()).sum();
    Some(format!(
        "continued:  {}  ({answers} member answer(s), {outcomes} delegation outcome(s))",
        continuations.len()
    ))
}

/// `  stopped: <why>` for a command the runtime stopped, nothing otherwise.
fn fmt_stopped(stopped: Option<&str>) -> String {
    stopped.map_or_else(String::new, |why| format!("  stopped: {why}"))
}

fn fmt_dur(ms: u64) -> String {
    if ms < 1000 {
        format!("{}ms", ms)
    } else {
        format!("{:.1}s", ms as f64 / 1000.0)
    }
}

const INPUT_INLINE_LIMIT: usize = 120;

/// Compact JSON for a tool call's input, truncated to 120 characters, prefixed
/// with two spaces so it appends directly onto a tool-call part. `None` renders
/// as an empty string so records without input gain no stray segment.
fn fmt_input_inline(input: Option<&serde_json::Value>) -> String {
    let Some(v) = input else {
        return String::new();
    };
    let s = serde_json::to_string(v).unwrap_or_default();
    match s.char_indices().nth(INPUT_INLINE_LIMIT) {
        Some((i, _)) => format!("  {}…", &s[..i]),
        None => format!("  {}", s),
    }
}

fn fmt_opt_f(opt: Option<f64>) -> String {
    match opt {
        None => "—".to_string(),
        Some(v) => format!("{:.0}", v),
    }
}

fn fmt_opt_dur(opt: Option<f64>) -> String {
    match opt {
        None => "—".to_string(),
        Some(v) => fmt_dur(v as u64),
    }
}

fn fmt_exit_codes(codes: &HashMap<i32, u32>) -> String {
    let ok_count = codes.get(&0).copied().unwrap_or(0);
    let mut parts: Vec<String> = Vec::new();
    if ok_count > 0 {
        parts.push(format!("{} ok", ok_count));
    }
    let mut failed: Vec<(&i32, &u32)> = codes.iter().filter(|(k, _)| **k != 0).collect();
    failed.sort_by_key(|(k, _)| *k);
    for (code, count) in &failed {
        parts.push(format!("{} failed (exit {})", count, code));
    }
    parts.join(", ")
}

/// How many characters of a sha256 the human-readable sections print. Long enough to
/// distinguish two hashes at a glance, short enough to leave a turn on one line; a `--body`
/// selector accepts any prefix of 8 or more.
const SHA_DISPLAY_LEN: usize = 12;

/// A hash abbreviated for reading, with an ellipsis marking what was cut. Never the value a
/// reader should copy back into `--body` blindly — though a 12-character prefix is accepted.
fn fmt_sha_short(sha: &str) -> String {
    fmt_id_short(sha, SHA_DISPLAY_LEN)
}

/// An id abbreviated to `len` characters, with an ellipsis when anything was cut.
fn fmt_id_short(id: &str, len: usize) -> String {
    match id.char_indices().nth(len) {
        Some((i, _)) => format!("{}…", &id[..i]),
        None => id.to_string(),
    }
}

/// `<n> ok, <n> refused-with-this-code`, in outcome order.
fn fmt_outcomes(counts: &OutcomeCounts) -> String {
    counts
        .iter()
        .map(|(outcome, count)| format!("{count} {outcome}"))
        .collect::<Vec<_>>()
        .join(", ")
}

fn fmt_session_short(id: &str) -> String {
    let short_len = "ses_".len() + 8;
    if id.len() > short_len {
        format!("{}...", &id[..short_len])
    } else {
        id.to_string()
    }
}

// ── Show ──────────────────────────────────────────────────────────────────────

/// The `── Turns ──` line counting the session's capped turns, printed only when there is one.
fn capped_line(capped_turns: u32) -> String {
    let turns = if capped_turns == 1 { "turn" } else { "turns" };
    format!("capped:     {capped_turns} {turns} stopped at the inference.max_tokens output cap")
}

/// How many `tool_call` records came from a code mode program through `murmur:bus`.
fn code_mode_call_count(m: &TraceMetrics) -> u32 {
    m.tool_call_records
        .iter()
        .filter(|rec| rec.code_mode.is_some())
        .count() as u32
}

/// The tool calls the `── Tool calls ──` section counts. Without code mode calls that is the
/// session's own total; with them it is every `tool_call` record, since `session_end` counts
/// only the calls that reached the `on-tool-call` event.
fn tool_call_total(m: &TraceMetrics) -> u32 {
    if code_mode_call_count(m) == 0 {
        m.total_tool_calls
    } else {
        m.tool_ok + m.tool_error
    }
}

/// The `count:` line of the `── Tool calls ──` section, ending `  code mode: N` when a code
/// mode program made any of the calls.
fn tool_call_count_line(m: &TraceMetrics) -> String {
    let total = tool_call_total(m);
    if total == 0 {
        return "count:      0".to_string();
    }
    let code_mode = code_mode_call_count(m);
    let (success, suffix) = if code_mode == 0 {
        (m.tool_success_rate().unwrap_or(0.0), String::new())
    } else {
        (
            100.0 * m.tool_ok as f64 / total as f64,
            format!("  code mode: {code_mode}"),
        )
    };
    format!(
        "count:      {}  ({} ok, {} error)  success {:.1}%{}",
        total, m.tool_ok, m.tool_error, success, suffix
    )
}

/// `read 12ms ✓  {"path":"a"}`: one call as a turn line or a code mode line prints it.
fn tool_call_part(rec: &ToolCallRecord) -> String {
    let icon = if rec.status == "ok" { "✓" } else { "✗" };
    format!(
        "{} {} {}{}",
        rec.tool_name,
        fmt_dur(rec.duration_ms),
        icon,
        fmt_input_inline(rec.input.as_ref())
    )
}

/// One code mode program's call, four spaces deeper than its turn line. `in_trace` is false
/// for a call whose code mode call no `tool_call` of the turn names.
fn code_mode_row(rec: &ToolCallRecord, call: &CodeModeCall, in_trace: bool) -> String {
    let unmatched = if in_trace {
        ""
    } else {
        "(code mode, call not in trace) "
    };
    let refused = call
        .refusal
        .as_ref()
        .map_or(String::new(), |reason| format!("  refused: {reason}"));
    format!("      ↳ {unmatched}{}{refused}", tool_call_part(rec))
}

/// The rows below the `── Tool calls ──` section's `latency:` line: one `  turn N` line per
/// turn listing the model's calls, or the turn's decision when it made none. A code mode
/// program's calls follow their turn line, grouped under the code mode call they ran in in that
/// call's turn-line order and in file order within a group; the calls whose code mode call is
/// not in the turn come last.
fn tool_call_rows(m: &TraceMetrics) -> Vec<String> {
    let mut by_turn: BTreeMap<u32, Vec<&ToolCallRecord>> = BTreeMap::new();
    for rec in &m.tool_call_records {
        by_turn.entry(rec.turn).or_default().push(rec);
    }
    let inference_map: BTreeMap<u32, &str> = m
        .inference_records
        .iter()
        .map(|rec| (rec.turn, rec.decision.as_str()))
        .collect();
    let all_turns: BTreeSet<u32> = by_turn
        .keys()
        .chain(inference_map.keys())
        .copied()
        .collect();
    let mut rows = Vec::new();
    for turn in all_turns {
        let records = by_turn.get(&turn).map(Vec::as_slice).unwrap_or_default();
        let (bus, model): (Vec<&ToolCallRecord>, Vec<&ToolCallRecord>) = records
            .iter()
            .copied()
            .partition(|rec| rec.code_mode.is_some());
        if !model.is_empty() {
            let parts: Vec<String> = model.iter().map(|rec| tool_call_part(rec)).collect();
            rows.push(format!("  turn {}  {}", turn, parts.join("  ")));
        } else if let Some(decision) = inference_map.get(&turn) {
            rows.push(format!("  turn {}  {}", turn, decision));
        } else if !bus.is_empty() {
            rows.push(format!("  turn {turn}"));
        }
        let mut groups: Vec<Vec<String>> = vec![Vec::new(); model.len()];
        let mut unmatched = Vec::new();
        for rec in bus {
            let Some(call) = &rec.code_mode else { continue };
            let host = call.repl_call_id.as_deref().and_then(|id| {
                model
                    .iter()
                    .position(|call_rec| call_rec.tool_call_id.as_deref() == Some(id))
            });
            match host {
                Some(index) => groups[index].push(code_mode_row(rec, call, true)),
                None => unmatched.push(code_mode_row(rec, call, false)),
            }
        }
        rows.extend(groups.into_iter().flatten());
        rows.extend(unmatched);
    }
    rows
}

fn print_show(m: &TraceMetrics) {
    capsule_runtime::report_println!("── Session ──────────────────────────────────────");
    capsule_runtime::report_println!("session:    {}", m.session_id);
    // Only for a capsule another capsule launched. One level up from here is where "why did this
    // run?" is answered, and this is the only line in the file that names it.
    if let Some(parent) = &m.spawned_by {
        match &m.spawned_by_delegation {
            Some(id) => capsule_runtime::report_println!("Spawned by {parent} (delegation {id})"),
            None => capsule_runtime::report_println!("Spawned by {parent}"),
        }
    }
    if let Some(formation) = &m.formation_id {
        capsule_runtime::report_println!("formation:  {formation}");
    }
    capsule_runtime::report_println!("capsule:    {} v{}", m.capsule_name, m.capsule_version);
    capsule_runtime::report_println!("model:      {}", m.model);
    if let Some(line) = &m.roster_inference {
        capsule_runtime::report_println!("inference:  {line}");
    }
    capsule_runtime::report_println!("status:     {}", m.exit_status);
    if m.ending_recorded {
        capsule_runtime::report_println!("duration:   {}", fmt_dur(m.duration_ms));
    } else {
        // The ending is where the runtime records its totals, so with none every total below is
        // the lines' own count, and says so.
        capsule_runtime::report_println!(
            "duration:   {}  (first to last event)",
            fmt_dur(m.duration_ms)
        );
        capsule_runtime::report_println!(
            "totals:     counted from the events recorded; no session_end recorded the session's own"
        );
    }
    if !m.capabilities.is_empty() {
        capsule_runtime::report_println!("{:<11} {}", "capabilities:", m.capabilities.join(", "));
    }
    if !m.tools_declared.is_empty() {
        capsule_runtime::report_println!("{:<11} {}", "tools:", m.tools_declared.join(", "));
    }
    // Artifacts a running capsule pinned rather than the operator: each reached the model
    // marked untrusted.
    if let Some(line) = runtime_pins_line(&m.runtime_artifacts) {
        capsule_runtime::report_println!("{line}");
    }
    // What was asked for against the class the session's commands ran under — the applied
    // tier's, not the most this host could back. A launch refuses a floor it cannot meet, so a
    // recorded `achieved` below `declared` is a trace from a runtime that did not.
    if let (Some(declared), Some(achieved)) = (&m.containment_declared, &m.containment_achieved) {
        // An unconfined session's commands ran as the operator: the line says as whom.
        let as_whom = match &m.unconfined {
            Some(unconfined) => format!(
                " (commands ran as {} with HOME {})",
                unconfined.user.as_deref().unwrap_or("<unknown user>"),
                unconfined.home.as_deref().unwrap_or("<unset>")
            ),
            None => String::new(),
        };
        capsule_runtime::report_println!(
            "{:<11} {} → {}{as_whom}",
            "containment:",
            declared,
            achieved
        );
    }
    // A light record keeps the grant set only as its digest.
    if let Some(sha) = &m.light_grants_sha256 {
        capsule_runtime::report_println!(
            "{:<11} light (grant set kept as sha256 {})",
            "records:",
            fmt_sha_short(sha)
        );
    }
    // An on_failure record is whole; the line says which level kept it.
    if m.records_on_failure {
        capsule_runtime::report_println!("{:<11} on_failure", "records:");
    }
    if let Some(exec) = m.workdir_exec {
        capsule_runtime::report_println!(
            "{:<11} {}",
            "workdir exec:",
            if exec { "yes" } else { "no" }
        );
    }
    if let Some(grant) = &m.userns_grant {
        capsule_runtime::report_println!("{:<11} {}", "userns:", grant);
    }
    if let Some(source) = &m.system_prompt_source {
        let sha = match &m.system_prompt_sha256 {
            Some(sha) => format!("  {}", fmt_sha_short(sha)),
            None => String::new(),
        };
        capsule_runtime::report_println!("{:<11} {}{}", "prompt:", source, sha);
    }
    if let Some(trimmed) = &m.capsule_trimmed {
        capsule_runtime::report_println!("{:<11} {}", "capsule:", trimmed);
    }
    if let Some(deadline) = &m.deadline {
        capsule_runtime::report_println!("{:<11} {}", "deadline:", session_deadline_line(deadline));
    }
    capsule_runtime::report_println!();

    // Beside the hook failures: on a `transport: process` session these are the only account of
    // an untested harness version, an unexpected auth mode, or a turn the harness refused.
    if !m.harness_lines.is_empty() {
        capsule_runtime::report_println!("── Harness ──────────────────────────────────────");
        for line in &m.harness_lines {
            capsule_runtime::report_println!("{}", line.0);
        }
        capsule_runtime::report_println!();
    }

    // Placed where it cannot be scrolled past: a hook that failed left the session running
    // as if it had returned nothing, and no other section says so.
    if !m.hook_failures.is_empty() {
        capsule_runtime::report_println!("── Hook failures ────────────────────────────────");
        for f in &m.hook_failures {
            capsule_runtime::report_println!("✗ {}  {}  {}", f.hook_name, f.event, f.arm);
        }
        capsule_runtime::report_println!();
    }

    // Beside the hook failures: a component stopped while it waited on the host leaves no other
    // line naming what it was waiting in.
    if !m.call_deadlines.is_empty() {
        capsule_runtime::report_println!("── Call deadlines ───────────────────────────────");
        for row in &m.call_deadlines {
            capsule_runtime::report_println!("{row}");
        }
        capsule_runtime::report_println!();
    }

    // Beside the hook failures, and for the same reason: this is the only record that something
    // an operator might go looking for is gone, and why.
    if !m.retentions.is_empty() {
        capsule_runtime::report_println!("── Retention ────────────────────────────────────");
        for r in &m.retentions {
            let dropped = r
                .messages_dropped
                .map(|n| format!(", {n} messages dropped"))
                .unwrap_or_default();
            capsule_runtime::report_println!(
                "{}  {}  removed {}{}",
                r.store,
                r.reason,
                r.removed,
                dropped
            );
            if !r.targets.is_empty() {
                capsule_runtime::report_println!("  {}", r.targets.join(", "));
            }
        }
        capsule_runtime::report_println!();
    }

    // A rewrite the runtime refused left the record as it was; this is the only account of it.
    if !m.record_checks.is_empty() {
        capsule_runtime::report_println!("── Record check ─────────────────────────────────");
        for row in &m.record_checks {
            capsule_runtime::report_println!("{row}");
        }
        capsule_runtime::report_println!();
    }

    if !m.context_seeds.is_empty() {
        capsule_runtime::report_println!("── Context ──────────────────────────────────────");
        for seed in &m.context_seeds {
            capsule_runtime::report_println!(
                "{}  {}  {} tokens (proposed {}, budget {})",
                seed.hook_name,
                seed.outcome,
                fmt_thousands(seed.tokens),
                fmt_thousands(seed.proposed_tokens),
                fmt_thousands(seed.budget_tokens)
            );
            if let Some(reason) = &seed.reason {
                capsule_runtime::report_println!("  reason:   {}", reason);
            }
            if !seed.message_ids.is_empty() {
                capsule_runtime::report_println!("  messages: {}", seed.message_ids.join(", "));
            }
        }
        capsule_runtime::report_println!();
    }

    capsule_runtime::report_println!("── Turns ────────────────────────────────────────");
    capsule_runtime::report_println!(
        "count:      {}  (max: {})",
        m.total_turns,
        m.max_turns
            .map_or_else(|| "no cap".to_string(), |max| max.to_string())
    );
    if let Some(line) = continued_line(&m.continuations) {
        capsule_runtime::report_println!("{line}");
    }
    if m.capped_turns > 0 {
        capsule_runtime::report_println!("{}", capped_line(m.capped_turns));
    }
    for line in m.keep_working_rows.iter().chain(&m.kept_working) {
        capsule_runtime::report_println!("{line}");
    }
    for line in m.done_check_rows.iter().chain(&m.done_checked) {
        capsule_runtime::report_println!("{line}");
    }
    for (turn, row) in &m.retries {
        capsule_runtime::report_println!("retry:      turn {turn}  {row}");
    }
    for line in failed_call_lines(&m.inference_records) {
        capsule_runtime::report_println!("{line}");
    }
    capsule_runtime::report_println!();

    capsule_runtime::report_println!("── Tokens ───────────────────────────────────────");
    capsule_runtime::report_println!(
        "input:      {}  (avg {}/turn)",
        fmt_thousands(m.total_input_tokens),
        fmt_opt_f(m.avg_input_per_turn())
    );
    capsule_runtime::report_println!(
        "output:     {}  (avg {}/turn)",
        fmt_thousands(m.total_output_tokens),
        fmt_opt_f(m.avg_output_per_turn())
    );
    capsule_runtime::report_println!(
        "total:      {}",
        fmt_thousands(m.total_input_tokens + m.total_output_tokens)
    );
    // The provider's or harness's own counts, beside the totals above. Under `transport: http`
    // those totals are the runtime's tiktoken estimate and the difference between the two lines
    // is estimator drift; under `process` only the cache and thinking members appear here,
    // because the harness's input and output counts are already the totals above.
    if let Some(p) = &m.provider_tokens {
        capsule_runtime::report_println!("provider:   {}", p.parts().join(", "));
    }
    capsule_runtime::report_println!();

    let wire_turns: Vec<&InferenceRecord> = m
        .inference_records
        .iter()
        .filter(|rec| rec.is_agent_loop() && rec.has_hashes())
        .collect();
    if !wire_turns.is_empty() || !m.tool_refreshes.is_empty() {
        capsule_runtime::report_println!("── Wire ─────────────────────────────────────────");
        for rec in &wire_turns {
            capsule_runtime::report_println!(
                "turn {}  system {}  tools {}  response {}  {} message{}",
                rec.turn,
                rec.system_sha
                    .as_deref()
                    .map(fmt_sha_short)
                    .unwrap_or_else(|| "—".to_string()),
                rec.tools_sha
                    .as_deref()
                    .map(fmt_sha_short)
                    .unwrap_or_else(|| "—".to_string()),
                rec.response_sha
                    .as_deref()
                    .map(fmt_sha_short)
                    .unwrap_or_else(|| "—".to_string()),
                rec.message_shas.len(),
                if rec.message_shas.len() == 1 { "" } else { "s" }
            );
        }
        for refresh in &m.tool_refreshes {
            capsule_runtime::report_println!(
                "refreshed:  turn {}  {}",
                refresh.turn,
                refresh.changes()
            );
        }
        if let Some(first) = wire_turns.first() {
            capsule_runtime::report_println!(
                "bodies:     mur trace show --body system --turn {}",
                first.turn
            );
        }
        capsule_runtime::report_println!();
    }

    capsule_runtime::report_println!("── Tool calls ───────────────────────────────────");
    capsule_runtime::report_println!("{}", tool_call_count_line(m));
    if tool_call_total(m) != 0 {
        capsule_runtime::report_println!(
            "latency:    avg {}",
            fmt_opt_dur(m.avg_tool_latency_ms())
        );
        for row in tool_call_rows(m) {
            capsule_runtime::report_println!("{row}");
        }
    }
    capsule_runtime::report_println!();

    capsule_runtime::report_println!("── Redundant calls ──────────────────────────────");
    capsule_runtime::report_println!("count:      {}", m.redundant_calls.len());
    for rec in &m.redundant_calls {
        // A plan step names no tool of its own, so its row is the site, the resource and the
        // prior site — one column shorter than a turn's.
        let caller = match &rec.tool_name {
            Some(name) => format!("{name}  "),
            None => String::new(),
        };
        capsule_runtime::report_println!(
            "  {}  {}{}  (re-reads {})",
            rec.site.label(),
            caller,
            rec.resource_id,
            rec.prior.label()
        );
    }
    capsule_runtime::report_println!();

    capsule_runtime::report_println!("── Skill calls ──────────────────────────────────");
    let total_skill = m.total_skill_calls();
    if total_skill == 0 {
        capsule_runtime::report_println!("count:      0");
    } else {
        capsule_runtime::report_println!(
            "count:      {}  ({} ok, {} error)  success {:.1}%",
            total_skill,
            m.skill_ok,
            m.skill_error,
            m.skill_success_rate().unwrap_or(0.0)
        );
        capsule_runtime::report_println!(
            "latency:    avg {}",
            fmt_opt_dur(m.avg_skill_latency_ms())
        );
        let mut by_turn: BTreeMap<u32, Vec<&SkillCallRecord>> = BTreeMap::new();
        for rec in &m.skill_call_records {
            by_turn.entry(rec.turn).or_default().push(rec);
        }
        for (turn, records) in &by_turn {
            let parts: Vec<String> = records
                .iter()
                .map(|rec| skill_call_show_entry(rec))
                .collect();
            capsule_runtime::report_println!("  turn {}  {}", turn, parts.join("  "));
        }
    }
    capsule_runtime::report_println!();

    if !m.artifacts_pulled.is_empty() {
        capsule_runtime::report_println!("── Pulled at runtime ────────────────────────────");
        for pulled in &m.artifacts_pulled {
            capsule_runtime::report_println!("{}", artifact_pulled_show_row(pulled));
        }
        capsule_runtime::report_println!();
    }

    capsule_runtime::report_println!("── Shell calls ──────────────────────────────────");
    if m.total_shell_calls == 0 {
        capsule_runtime::report_println!("count:      0");
    } else {
        capsule_runtime::report_println!("count:      {}", m.total_shell_calls);
        capsule_runtime::report_println!("exit codes: {}", fmt_exit_codes(&m.shell_exit_codes));
        capsule_runtime::report_println!(
            "latency:    avg {}",
            fmt_opt_dur(m.avg_shell_latency_ms())
        );
        if m.stalled_stops > 0 {
            capsule_runtime::report_println!("stopped:    {} stalled", m.stalled_stops);
        }
    }
    capsule_runtime::report_println!();

    if !m.background_rows.is_empty() {
        capsule_runtime::report_println!("── Background commands ──────────────────────────");
        for row in &m.background_rows {
            capsule_runtime::report_println!("{row}");
        }
        capsule_runtime::report_println!();
    }

    if !m.stalled_rows.is_empty() {
        capsule_runtime::report_println!("── Stalled commands ─────────────────────────────");
        for row in m.stalled_rows.iter().flatten() {
            capsule_runtime::report_println!("{row}");
        }
        capsule_runtime::report_println!();
    }

    capsule_runtime::report_println!("── Compaction ───────────────────────────────────");
    match &m.compaction {
        None => capsule_runtime::report_println!("fired:      no"),
        Some(c) => capsule_runtime::report_println!(
            "fired:      yes  at turn {}  ({} → {} tokens)",
            c.turn,
            fmt_thousands(c.tokens_before),
            fmt_thousands(c.tokens_after)
        ),
    }
    for d in &m.compactions_declined {
        capsule_runtime::report_println!(
            "declined:   at turn {}  ({} tokens)  {}",
            d.turn,
            fmt_thousands(d.tokens),
            d.reason
        );
    }

    let call_settings = call_settings_rows(&m.inference_records);
    if !call_settings.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Call settings ────────────────────────────────");
        for row in &call_settings {
            capsule_runtime::report_println!("{row}");
        }
    }

    if let Some(formation) = &m.formation_ended {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Formation ended ──────────────────────────────");
        capsule_runtime::report_println!("{}", formation_ended_show_row(formation));
    }

    if let Some(spawner) = &m.spawner_ended {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Spawner ended ────────────────────────────────");
        capsule_runtime::report_println!("{}", spawner_ended_show_row(spawner));
    }

    if !m.deadline_rows.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Session status and deadline ──────────────────");
        for row in &m.deadline_rows {
            capsule_runtime::report_println!("{row}");
        }
    }

    if !m.cancels.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Cancelled ────────────────────────────────────");
        for c in &m.cancels {
            capsule_runtime::report_println!(
                "task_canceled  at {}  {}",
                c.phase,
                cancel_residue(&c.detached_work_ids, &c.delegation_ids)
            );
        }
    }

    if !m.rejections.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Rejected ─────────────────────────────────────");
        for r in &m.rejections {
            capsule_runtime::report_println!("{}", rejected_show_row(r));
        }
    }

    if !m.failures.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Failed ───────────────────────────────────────");
        for f in &m.failures {
            let task = f
                .task_id
                .as_deref()
                .map(|task_id| format!("  {task_id}"))
                .unwrap_or_default();
            let turn = f
                .turn
                .map(|turn| format!("  at turn {turn}"))
                .unwrap_or_default();
            capsule_runtime::report_println!("task_failed  {}{task}{turn}", f.cause);
            capsule_runtime::report_println!("  reason: {}", f.reason);
        }
    }

    if !m.reopens.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Reopens ──────────────────────────────────────");
        for r in &m.reopens {
            let reason: String = r.reason.chars().take(80).collect();
            let next_attempt = r
                .next_attempt()
                .map(|next| format!("{next}  "))
                .unwrap_or_default();
            capsule_runtime::report_println!(
                "reopen {}  by {}  {next_attempt}“{}”",
                r.reopen_number,
                r.hook_name,
                reason
            );
        }
    }

    if !m.denials.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Denied calls ─────────────────────────────────");
        for d in &m.denials {
            let reason: String = d.reason.chars().take(80).collect();
            capsule_runtime::report_println!(
                "turn {}  {}  {}  by {}  “{}”",
                d.turn,
                d.event,
                d.target,
                d.hook_name,
                reason
            );
        }
    }

    // Beside the hook denials and for the same reason: no `shell` or `tool_call` line exists for
    // a refused call, so this is the only account of it. The count is the comparable number — a
    // run that attempted a protected write and was refused is a different result from one that
    // never tried.
    if !m.protected_path_denials.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Protected paths ──────────────────────────────");
        capsule_runtime::report_println!(
            "protected-path refusals: {}",
            m.protected_path_denials.len()
        );
        for d in &m.protected_path_denials {
            capsule_runtime::report_println!(
                "turn {}  {}  {}  path {}  rule {}  ({})",
                d.turn,
                d.call,
                d.target,
                d.path,
                d.rule,
                d.signal
            );
        }
    }

    if !m.resource_lists.is_empty() || !m.resource_reads.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Resource plane ───────────────────────────────");
        if !m.resource_lists.is_empty() {
            capsule_runtime::report_println!("list:       {}", fmt_outcomes(&m.resource_lists));
        }
        if !m.resource_reads.is_empty() {
            capsule_runtime::report_println!("read:       {}", fmt_outcomes(&m.resource_reads));
        }
    }

    // Only a capsule that declares alternates names a choice per turn, so a cost change between
    // two turns can be traced to the model that served each.
    let served: Vec<&InferenceRecord> = m
        .inference_records
        .iter()
        .filter(|rec| rec.is_agent_loop() && rec.served_by.is_some())
        .collect();
    if !served.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Driver choices ───────────────────────────────");
        for rec in served {
            if let Some((choice, model)) = &rec.served_by {
                capsule_runtime::report_println!("turn {}  on {choice} ({model})", rec.turn);
            }
        }
    }

    if !m.control_changes.is_empty() || !m.control_refusals.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Control ──────────────────────────────────────");
        for record in &m.control_changes {
            capsule_runtime::report_println!(
                "{}",
                control_change_line(&record.change, Some(record.applied_turn))
            );
        }
        if !m.control_refusals.is_empty() {
            capsule_runtime::report_println!("refused:    {}", fmt_outcomes(&m.control_refusals));
        }
    }

    if !m.peer_mints.is_empty() || !m.peer_redeems.is_empty() || !m.peer_fetches.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Peer files ───────────────────────────────────");
        if !m.peer_mints.is_empty() {
            capsule_runtime::report_println!("minted:     {}", fmt_outcomes(&m.peer_mints));
        }
        if !m.peer_redeems.is_empty() {
            capsule_runtime::report_println!("redeemed:   {}", fmt_outcomes(&m.peer_redeems));
        }
        if !m.peer_fetches.is_empty() {
            capsule_runtime::report_println!("fetched:    {}", fmt_outcomes(&m.peer_fetches));
        }
    }

    if !m.delegations.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Delegations ──────────────────────────────────");
        for d in &m.delegations {
            capsule_runtime::report_println!(
                "{}  {}@{}  {}  {}",
                d.delegation_id.as_deref().unwrap_or("(none)"),
                d.capsule,
                d.version,
                d.child_session_id.as_deref().unwrap_or("(no child)"),
                d.outcome.as_deref().unwrap_or("in flight"),
            );
            // Carried on every outcome that is not `completed`, which is exactly where the
            // runtime writes one: a delegation that did nothing shows why rather than nothing.
            if let Some(reason) = &d.reason {
                capsule_runtime::report_println!("  {reason}");
            }
            // The one thing in this file that points outside it: the child's records directory,
            // as the child reported it. A trace without one kept the child's trace in its
            // directory, relative to this capsule's accessible workdir, under its session id.
            match (&d.child_records_dir, &d.child_workdir, &d.child_session_id) {
                (Some(records), _, _) => {
                    capsule_runtime::report_println!("  child trace: {records}/trace.jsonl");
                }
                (None, Some(workdir), Some(child)) => {
                    capsule_runtime::report_println!(
                        "  child trace: {workdir}/.murmur/{child}/trace.jsonl"
                    );
                }
                _ => {}
            }
        }
    }

    if !m.member_calls.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Member calls ─────────────────────────────────");
        for call in &m.member_calls {
            capsule_runtime::report_println!("{}", member_call_show_row(call));
        }
    }

    if !m.plan_runs.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── Plan ─────────────────────────────────────────");
        for run in &m.plan_runs {
            capsule_runtime::report_println!(
                "{}  {}  {} step{}  {}",
                run.plan_id,
                run.outcome.as_deref().unwrap_or("in flight"),
                run.step_count,
                if run.step_count == 1 { "" } else { "s" },
                fmt_dur(run.duration_ms)
            );
            capsule_runtime::report_println!(
                "steps:      {} succeeded, {} failed, {} skipped",
                run.steps_succeeded,
                run.steps_failed,
                run.steps_skipped
            );
            if let Some(step) = &run.failed_step {
                capsule_runtime::report_println!("failed at:  {step}");
            }
            // Written only when the run ended for a reason no step's own line carries — a plan
            // that would not parse, a host that refused the scope, a DAG with nothing to run.
            if let Some(reason) = &run.reason {
                capsule_runtime::report_println!("  {reason}");
            }
            // In authored order, so the DAG reads the way it was written and a step that never
            // ran is still listed. A settled step the `plan_start` does not name — a partial
            // trace, or one holding only step lines — is appended rather than dropped.
            let declared: Vec<&str> = run
                .declared
                .iter()
                .map(|shape| shape.step_id.as_str())
                .collect();
            let extra = run
                .steps
                .iter()
                .map(|step| step.step_id.as_str())
                .filter(|id| !declared.contains(id));
            for step_id in declared.iter().copied().chain(extra) {
                let shape = run.declared.iter().find(|shape| shape.step_id == step_id);
                let settled = run.steps.iter().find(|step| step.step_id == step_id);
                let kind = settled
                    .map(|step| step.kind.as_str())
                    .or(shape.map(|shape| shape.kind.as_str()))
                    .unwrap_or("—");
                let status = match settled {
                    Some(step) => format!("{}  {}", step.status, fmt_dur(step.duration_ms)),
                    None => "not run".to_string(),
                };
                let attempts = match settled {
                    Some(step) if step.attempts > 1 => format!("  {} attempts", step.attempts),
                    _ => String::new(),
                };
                let depends_on = shape
                    .map(|shape| fmt_depends_on(&shape.depends_on))
                    .unwrap_or_default();
                // Marked because it is the one kind of step whose `skipped` needs no failure to
                // explain it: an `if` that evaluated false settles the step without dispatch.
                let conditional = match shape {
                    Some(shape) if shape.has_condition => "  conditional",
                    _ => "",
                };
                capsule_runtime::report_println!(
                    "  {step_id}  {kind}  {status}{attempts}{depends_on}{conditional}"
                );
                if let Some(error) = settled.and_then(|step| step.error.as_deref()) {
                    capsule_runtime::report_println!("    {error}");
                }
            }
        }
    }

    if !m.a2a_tasks_received.is_empty() || !m.a2a_sends.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!("── A2A ──────────────────────────────────────────");
        capsule_runtime::report_println!("{}", received_line(&m.a2a_tasks_received));
        capsule_runtime::report_println!(
            "sent:       {} message{}",
            m.a2a_sends.len(),
            if m.a2a_sends.len() == 1 { "" } else { "s" }
        );
        let mut peers: Vec<&String> = Vec::new();
        for url in &m.a2a_sends {
            if !peers.contains(&url) {
                peers.push(url);
            }
        }
        for url in peers {
            capsule_runtime::report_println!("  → {}", url);
        }
    }
}

// ── Bodies ────────────────────────────────────────────────────────────────────

/// The content-addressed store the runtime writes beside `trace.jsonl` under
/// `trace.capture: content`, one file per distinct body named by its own sha256. Spelled out
/// here because the runtime's own constant is private to `capsule-runtime`.
pub(crate) const BLOB_DIR_NAME: &str = "blobs";

/// The shortest `--body <sha>` prefix that is accepted. Eight hex characters is where a
/// prefix stops being a plausible typo for one of the named selectors.
const SHA_PREFIX_MIN: usize = 8;

/// The length of a full lowercase-hex sha256 — a blob's whole filename.
const SHA_FULL_LEN: usize = 64;

/// One piece of the request a turn put on the wire.
#[derive(Clone, Copy)]
enum WirePiece {
    System,
    Tools,
    Response,
    /// The message at this 0-based position in the turn's `message_shas`.
    Message(usize),
}

impl WirePiece {
    /// How the piece is named in a failure message, reading as prose after a turn number.
    fn label(self) -> String {
        match self {
            WirePiece::System => "system prompt".to_string(),
            WirePiece::Tools => "tool schemas".to_string(),
            WirePiece::Response => "response".to_string(),
            WirePiece::Message(i) => format!("message {i}"),
        }
    }
}

/// What a `--body` argument names.
enum BodySelector {
    /// A piece of one named turn's request, resolved against that turn's `inference` record.
    Piece(WirePiece),
    /// A hash given directly: a full sha256, or a prefix of at least [`SHA_PREFIX_MIN`]
    /// characters naming exactly one hash in the trace.
    Sha(String),
}

fn parse_body_selector(arg: &str) -> Result<BodySelector, CliError> {
    match arg {
        "system" => return Ok(BodySelector::Piece(WirePiece::System)),
        "tools" => return Ok(BodySelector::Piece(WirePiece::Tools)),
        "response" => return Ok(BodySelector::Piece(WirePiece::Response)),
        _ => {}
    }
    if let Some(index) = arg.strip_prefix("message:") {
        let i: usize = index.parse().map_err(|_| {
            CliError::new(
                E_TRC_001,
                format!("--body message:<i> expects a 0-based index, got '{index}'"),
            )
        })?;
        return Ok(BodySelector::Piece(WirePiece::Message(i)));
    }
    let is_hash = arg.len() >= SHA_PREFIX_MIN
        && arg.len() <= SHA_FULL_LEN
        && arg
            .chars()
            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c));
    if is_hash {
        return Ok(BodySelector::Sha(arg.to_string()));
    }
    Err(CliError::new(
        E_TRC_001,
        format!(
            "unrecognised --body selector '{arg}' — expected system, tools, response, \
             message:<i>, or a sha256 (full, or a prefix of {SHA_PREFIX_MIN}+ characters)"
        ),
    ))
}

/// Every hash a trace names that a blob could be stored under, plus the agent loop's own
/// turns. Built without requiring a `session_end`, so a body can be pulled out of a session
/// that is still running.
struct WireIndex {
    turns: Vec<WireTurn>,
    /// In file order, deduplicated: `session_start.system_prompt_sha256`, each turn's system,
    /// tools, response and message hashes, and each `a2a_task_received.message_sha256`.
    known_hashes: Vec<String>,
}

/// One agent-loop turn `--turn` can name, with the task its line belongs to.
struct WireTurn {
    record: InferenceRecord,
    /// `None` on a line that carries no `task_id`.
    task_id: Option<String>,
}

impl WireIndex {
    fn build(records: Vec<TraceRecord>) -> Self {
        let mut turns = Vec::new();
        let mut known_hashes: Vec<String> = Vec::new();
        fn note(hash: Option<&String>, known: &mut Vec<String>) {
            if let Some(h) = hash {
                if !known.iter().any(|k| k == h) {
                    known.push(h.clone());
                }
            }
        }
        for TraceRecord { identity, event } in records {
            match event {
                TraceEvent::SessionStart(e) => {
                    note(e.system_prompt_sha256.as_ref(), &mut known_hashes);
                }
                // A failed call sent no body the runtime kept, so `--turn` never offers it.
                TraceEvent::Inference(e) if !e.is_failed_agent_loop_call() => {
                    let record = InferenceRecord {
                        turn: e.turn,
                        decision: e.decision,
                        origin: e.origin,
                        system_sha: e.system_sha,
                        tools_sha: e.tools_sha,
                        response_sha: e.response_sha,
                        message_shas: e.message_shas,
                        served_by: None,
                        failure: None,
                        settings: None,
                    };
                    note(record.system_sha.as_ref(), &mut known_hashes);
                    note(record.tools_sha.as_ref(), &mut known_hashes);
                    note(record.response_sha.as_ref(), &mut known_hashes);
                    for sha in &record.message_shas {
                        note(Some(sha), &mut known_hashes);
                    }
                    if record.is_agent_loop() {
                        turns.push(WireTurn {
                            record,
                            task_id: identity.task_id,
                        });
                    }
                }
                TraceEvent::A2aTaskReceived(e) => {
                    note(e.message_sha256.as_ref(), &mut known_hashes);
                }
                _ => {}
            }
        }
        WireIndex {
            turns,
            known_hashes,
        }
    }

    /// Every agent-loop turn numbered `n`, in file order. More than one in a session that ran
    /// several tasks, each numbered from 0, and in a trace whose runtime numbered a continued
    /// task's attempts each from 0.
    fn turns_numbered(&self, n: u32) -> Vec<&WireTurn> {
        self.turns.iter().filter(|t| t.record.turn == n).collect()
    }

    /// `1, 2, 3` — the turns a `--turn` argument can name.
    fn turn_list(&self) -> String {
        self.turns
            .iter()
            .map(|t| t.record.turn.to_string())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The hash a selector names, and how that hash is described in a failure message.
fn resolve_body_hash(
    index: &WireIndex,
    arg: &str,
    selector: BodySelector,
    turn: Option<u32>,
    blob_dir: &Path,
) -> Result<(String, String), CliError> {
    let piece = match selector {
        BodySelector::Sha(prefix) => {
            let matches: Vec<&String> = index
                .known_hashes
                .iter()
                .filter(|h| h.starts_with(&prefix))
                .collect();
            return match matches.len() {
                1 => Ok((matches[0].clone(), matches[0].clone())),
                0 => {
                    // A full hash the trace never named is still resolvable when its body is
                    // on disk; otherwise the honest answer is that nothing named it.
                    if prefix.len() == SHA_FULL_LEN && blob_dir.join(&prefix).exists() {
                        Ok((prefix.clone(), prefix.clone()))
                    } else {
                        Err(CliError::new(
                            E_TRC_001,
                            format!("no hash in this trace matches {arg}"),
                        ))
                    }
                }
                n => Err(CliError::new(
                    E_TRC_001,
                    format!(
                        "{arg} matches {n} hashes in this trace — provide more characters\n{}",
                        matches
                            .iter()
                            .map(|h| format!("  {h}"))
                            .collect::<Vec<_>>()
                            .join("\n")
                    ),
                )),
            };
        }
        BodySelector::Piece(piece) => piece,
    };

    let Some(n) = turn else {
        let turns = if index.turns.is_empty() {
            "this trace has no inference records".to_string()
        } else {
            format!("this trace has turns {}", index.turn_list())
        };
        return Err(CliError::new(
            E_TRC_001,
            format!("--turn is required with --body {arg}; {turns}"),
        ));
    };
    let matches = index.turns_numbered(n);
    let Some(first) = matches.first() else {
        return Err(CliError::new(
            E_TRC_001,
            format!("turn {n} has no inference record in this trace"),
        ));
    };
    if matches.len() > 1 && matches.iter().any(|t| t.record.has_hashes()) {
        return Err(ambiguous_turn(n, &matches));
    }
    let record = &first.record;
    if !record.has_hashes() {
        return Err(CliError::new(
            E_TRC_001,
            format!(
                "turn {n} recorded no content hashes — the session ran under trace.capture: none"
            ),
        ));
    }

    let hash = match piece {
        WirePiece::System => record.system_sha.clone(),
        WirePiece::Tools => record.tools_sha.clone(),
        WirePiece::Response => record.response_sha.clone(),
        WirePiece::Message(i) => {
            if i >= record.message_shas.len() {
                return Err(CliError::new(
                    E_TRC_001,
                    format!(
                        "turn {n} recorded {} message{}; there is no message {i}",
                        record.message_shas.len(),
                        if record.message_shas.len() == 1 {
                            ""
                        } else {
                            "s"
                        }
                    ),
                ));
            }
            Some(record.message_shas[i].clone())
        }
    };
    let label = piece.label();
    let hash =
        hash.ok_or_else(|| CliError::new(E_TRC_001, format!("turn {n} recorded no {label} hash")))?;
    Ok((hash.clone(), format!("turn {n} {label} {hash}")))
}

/// The refusal for a `--turn` that names several agent-loop turns, listing each one's hashes so
/// the reader can name exactly one with a `<sha256>` selector instead.
fn ambiguous_turn(n: u32, matches: &[&WireTurn]) -> CliError {
    fn hash(sha: &Option<String>) -> &str {
        sha.as_deref().unwrap_or("-")
    }
    let rows = matches
        .iter()
        .map(|t| {
            let task = t
                .task_id
                .as_ref()
                .map(|id| format!("task {id}  "))
                .unwrap_or_default();
            format!(
                "  {task}system {}  response {}",
                hash(&t.record.system_sha),
                hash(&t.record.response_sha)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    CliError::new(
        E_TRC_001,
        format!(
            "--turn {n} names {} turns in this trace: turn numbers restart at 0 for each task \
             in a session that ran several, and a trace written by a runtime that restarted \
             them when a task continued repeats them within one task\n{rows}\n\
             pass one of these hashes to --body instead of --turn",
            matches.len()
        ),
    )
}

/// Print the recorded body behind one hash to stdout, and nothing else — no header, no added
/// newline — so the output pipes into `sha256sum` and matches the blob's own name.
fn print_body(path: &Path, arg: &str, turn: Option<u32>) -> Result<(), CliError> {
    let selector = parse_body_selector(arg)?;
    let index = WireIndex::build(parse_trace_records(path)?);
    let blob_dir = path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(BLOB_DIR_NAME);
    let (hash, described) = resolve_body_hash(&index, arg, selector, turn, &blob_dir)?;

    let blob = blob_dir.join(&hash);
    let bytes = fs::read(&blob).map_err(|e| match e.kind() {
        // The hash is recorded, so the session ran under `meta` or better; a body that is not
        // on disk means no body was ever stored, not that a file went missing.
        std::io::ErrorKind::NotFound => CliError::new(
            E_TRC_001,
            format!("{described}: recorded under capture: meta; no body was stored"),
        ),
        _ => CliError::new(E_IO_003, format!("failed to read {}: {e}", blob.display())),
    })?;

    // A reader that stops early has the bytes it wanted; any other refusal is reported by `main`.
    capsule_runtime::diagnostic::report_to_stdout(&bytes);
    Ok(())
}

pub(crate) fn run_trace_show(
    session: Option<String>,
    workdir_arg: Option<PathBuf>,
    body: Option<String>,
    turn: Option<u32>,
) -> Result<(), CliError> {
    let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let given_workdir = workdir_arg.is_some();
    let workdir = workdir_arg.unwrap_or_else(|| current_dir.join("workdir"));
    if let Some(formation) = session
        .as_deref()
        .filter(|arg| arg.starts_with(FORMATION_ID_PREFIX))
    {
        if body.is_some() || turn.is_some() {
            return Err(CliError::new(
                E_TRC_001,
                "--body and --turn read one session's trace; a formation id names several sessions",
            ));
        }
        // With no `--workdir`, the directory a roster runs from is searched too: its entry
        // member's `--workdir` is the roster's directory, so it records under that directory's
        // records group.
        let entry_root = if given_workdir {
            None
        } else {
            Some(session_address::records_group(&current_dir)?)
        };
        return run_formation_show(
            formation,
            &session_address::records_group(&workdir)?,
            entry_root,
        );
    }
    if body.is_none() && turn.is_some() {
        return Err(CliError::new(
            E_TRC_001,
            "--turn has no meaning without --body",
        ));
    }
    let path = resolve_session(session, &workdir)?;
    if let Some(arg) = &body {
        return print_body(&path, arg, turn);
    }
    let (metrics, tasks) = load_metrics_for_show(&path)?;
    print_show(&metrics);
    print_record_mark(&path);
    if tasks.len() > 1 {
        capsule_runtime::report_println!("── Tasks ───────────────────────────────────────");
        for (i, t) in tasks.iter().enumerate() {
            let short_id = if t.task_id.len() >= 12 {
                &t.task_id[..12]
            } else {
                &t.task_id
            };
            let reopen_note = if t.reopen_count > 0 {
                format!("  reopens: {}", t.reopen_count)
            } else {
                String::new()
            };
            let capped_note = if t.capped_turns > 0 {
                format!("  capped: {}", t.capped_turns)
            } else {
                String::new()
            };
            capsule_runtime::report_println!(
                "task {}  {}  turns: {}  in: {}  out: {}  {}  {}{}{}",
                i + 1,
                short_id,
                t.turns,
                fmt_thousands(t.input_tokens),
                fmt_thousands(t.output_tokens),
                t.exit_status,
                fmt_dur(t.duration_ms),
                reopen_note,
                capped_note
            );
        }
    }
    if let Some(formation) = &metrics.formation_id {
        // Written by a runtime, so it parses; a value that does not names no formation to list.
        if let (Ok(formation), Some(root)) = (FormationId::parse(formation), session_root(&path)) {
            let search = search_formation(&root, formation_member_roots(&formation), &formation)?;
            capsule_runtime::report_println!();
            print_formation(&formation, &search);
        }
    }
    Ok(())
}

/// `mur trace show frm_<id>`: every session under `root`, under `entry_root` when there is one,
/// and under each of the formation's peer directories in the murmur home, whose `session_start`
/// names the formation, and how each ended.
fn run_formation_show(arg: &str, root: &Path, entry_root: Option<PathBuf>) -> Result<(), CliError> {
    let formation = FormationId::parse(arg)
        .map_err(|_| CliError::new(E_TRC_002, format!("'{arg}' is not a formation id")))?;
    let more = entry_root
        .into_iter()
        .chain(formation_member_roots(&formation))
        .collect();
    let search = search_formation(root, more, &formation)?;
    if search.found.members.is_empty() {
        let roots: Vec<String> = search
            .searched
            .iter()
            .map(|searched| searched.root.display().to_string())
            .collect();
        return Err(CliError::new(
            E_TRC_002,
            format!(
                "no session under {} belongs to formation {formation}",
                roots.join(", ")
            ),
        ));
    }
    print_formation(&formation, &search);
    Ok(())
}

/// The session root a resolved `trace.jsonl` sits in: the parent of its session directory.
fn session_root(trace: &Path) -> Option<PathBuf> {
    let session_dir = trace.parent().filter(|dir| !dir.as_os_str().is_empty());
    match session_dir.and_then(Path::parent) {
        Some(root) if !root.as_os_str().is_empty() => Some(root.to_path_buf()),
        _ => fs::canonicalize(trace)
            .ok()?
            .parent()?
            .parent()
            .map(Path::to_path_buf),
    }
}

/// The Formation section: a `searched:` line per root, one row per member found under any of
/// them by session id, then every `call-member` call they record and every task a member received
/// that no member sent.
///
/// Follows no delegation edge out of the searched roots, so a member's child recorded elsewhere
/// is counted and pointed at rather than listed.
fn print_formation(formation: &FormationId, search: &FormationSearch) {
    capsule_runtime::report_println!("── Formation ────────────────────────────────────");
    capsule_runtime::report_println!("formation:  {formation}");
    for line in searched_lines(search) {
        capsule_runtime::report_println!("{line}");
    }
    let found = &search.found;
    for line in formation_member_lines(&found.members) {
        capsule_runtime::report_println!("{line}");
    }
    if !found.children_elsewhere.is_empty() {
        capsule_runtime::report_println!(
            "delegated children not under these roots: {} — `mur trace show <member>` names each child trace",
            found.children_elsewhere.len()
        );
    }
    let rows = formation_rows(&found.members);
    for line in formation_summary_lines(&rows) {
        capsule_runtime::report_println!("{line}");
    }
    for line in formation_row_lines(&rows) {
        capsule_runtime::report_println!("{line}");
    }
}

/// The `calls:` line when any row is a call, and the `tasks:` line when any is a task no member
/// sent, counting those by kind of sender:
/// `tasks:      3 not from a member — operator 1, credential 1, public 1`.
fn formation_summary_lines(rows: &[FormationRow]) -> Vec<String> {
    let calls = rows
        .iter()
        .filter(|row| matches!(row, FormationRow::Call(_)))
        .count();
    let senders: Vec<&ReceivedFrom> = rows
        .iter()
        .filter_map(|row| match row {
            FormationRow::Task(task) => Some(&task.from),
            FormationRow::Call(_) => None,
        })
        .collect();
    let mut lines = Vec::new();
    if calls > 0 {
        lines.push(format!("calls:      {calls}"));
    }
    if !senders.is_empty() {
        lines.push(format!(
            "tasks:      {} not from a member — {}",
            senders.len(),
            kind_counts_text(&sender_kind_counts(senders.iter().copied()))
        ));
    }
    lines
}

/// One row per formation member: its session id, its roster name (`-` for a session with none),
/// its capsule and how it ended, then who delegated it and whom it may call, in aligned columns.
fn formation_member_lines(members: &[RecordedMember]) -> Vec<String> {
    let name_width = members
        .iter()
        .map(|member| member.member.as_deref().unwrap_or("-").chars().count())
        .max()
        .unwrap_or(0);
    let capsule_width = members
        .iter()
        .map(|member| member.capsule.chars().count())
        .max()
        .unwrap_or(0);
    members
        .iter()
        .map(|member| {
            let mut line = format!(
                "{:<36}  {:<name_width$}  {:<capsule_width$}  {}",
                member.session_id,
                member.member.as_deref().unwrap_or("-"),
                member.capsule,
                member.exit_status.as_deref().unwrap_or("no session_end"),
            );
            if let Some(parent) = &member.spawned_by {
                line.push_str(&format!("  spawned by {parent}"));
            }
            if !member.callees.is_empty() {
                line.push_str(&format!("  may call {}", member.callees.join(", ")));
            }
            line
        })
        .collect()
}

/// One line per formation row, indented two spaces per depth, in aligned columns.
///
/// A call row: the call id, `caller → callee`, how it ended, its duration, whether its answer
/// was delivered, and the notes for a missing side. A task row: the task id, `<sender> → member`,
/// its `task_end` status or `outstanding`, its duration, no delivery, and where its message is.
fn formation_row_lines(rows: &[FormationRow]) -> Vec<String> {
    let cells: Vec<[String; 6]> = rows
        .iter()
        .map(|row| match row {
            FormationRow::Call(call) => call_cells(call),
            FormationRow::Task(task) => task_cells(task),
        })
        .collect();
    let width = |column: usize| {
        cells
            .iter()
            .map(|row| row[column].chars().count())
            .max()
            .unwrap_or(0)
    };
    let widths = [width(0), width(1), width(2), width(3), width(4)];
    cells
        .iter()
        .map(|row| {
            let mut line = String::new();
            for (cell, width) in row.iter().zip(widths) {
                line.push_str(&format!("{cell:<width$}  "));
            }
            line.push_str(&row[5]);
            line.trim_end().to_string()
        })
        .collect()
}

/// A task row's six cells: see [`formation_row_lines`].
fn task_cells(task: &FormationTask) -> [String; 6] {
    let (status, duration) = match &task.ending {
        Some(status) => (status.clone(), fmt_dur(task.duration_ms)),
        None => ("outstanding".to_string(), "-".to_string()),
    };
    [
        format!("{}{}", "  ".repeat(task.depth), task.task_id),
        format!("{} → {}", task.from.label(), task.member),
        status,
        duration,
        String::new(),
        task.note(),
    ]
}

/// A call row's six cells: see [`formation_row_lines`].
fn call_cells(call: &FormationCall) -> [String; 6] {
    let id = format!(
        "{}{}",
        "  ".repeat(call.depth),
        call.call_id.as_deref().unwrap_or("(no call id)")
    );
    let pair = format!("{} → {}", call.caller, call.callee);
    let (status, duration, delivery) = match &call.ending {
        CallEnding::Ended {
            status,
            duration_ms,
            delivered,
        } => (
            status.clone(),
            fmt_dur(*duration_ms),
            if *delivered {
                "delivered"
            } else {
                "not delivered"
            },
        ),
        CallEnding::Outstanding => ("outstanding".to_string(), "-".to_string(), ""),
        CallEnding::Unknown => ("unknown".to_string(), "-".to_string(), ""),
        CallEnding::TaskEnded {
            status,
            duration_ms,
        } => (status.clone(), fmt_dur(*duration_ms), ""),
        CallEnding::Refused => ("refused".to_string(), "-".to_string(), ""),
        CallEnding::Failed { duration_ms } => ("failed".to_string(), fmt_dur(*duration_ms), ""),
    };
    let note = call
        .request_note
        .clone()
        .into_iter()
        .chain(
            call.gap
                .as_ref()
                .map(|gap| gap.note(&call.caller, &call.callee)),
        )
        .chain((call.busy_offers > 0).then(|| busy_note(call.busy_offers)))
        .chain(no_answer_below_note(&call.no_answer_below))
        .collect::<Vec<_>>()
        .join("; ");
    [id, pair, status, duration, delivery.to_string(), note]
}

/// The A2A section's `received:` line: how many tasks arrived, then how many from each kind of
/// caller, most first and ties in [`sender_kind_counts`] order:
/// `received:   3 tasks — member 2, operator 1`.
fn received_line(senders: &[ReceivedFrom]) -> String {
    let mut line = format!(
        "received:   {} task{}",
        senders.len(),
        if senders.len() == 1 { "" } else { "s" }
    );
    if !senders.is_empty() {
        let mut counts = sender_kind_counts(senders);
        counts.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        line.push_str(&format!(" — {}", kind_counts_text(&counts)));
    }
    line
}

/// `operator 1, public 2`: each kind and its count, in the order given.
fn kind_counts_text(counts: &[(&str, usize)]) -> String {
    counts
        .iter()
        .map(|(kind, count)| format!("{kind} {count}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One `searched:` line per root a formation search read, naming why a root could not be read.
fn searched_lines(search: &FormationSearch) -> Vec<String> {
    search
        .searched
        .iter()
        .map(|searched| match &searched.unreadable {
            None => format!("searched:   {}", searched.root.display()),
            Some(why) => format!(
                "searched:   {}  could not be read: {why}",
                searched.root.display()
            ),
        })
        .collect()
}

/// `mur trace steps` with a formation id: it walks one session's turns, and a formation is
/// several sessions.
fn steps_refuses_a_formation(formation: &str) -> CliError {
    CliError::new(
        E_TRC_001,
        format!(
            "mur trace steps reads one session's trace; a formation id names several sessions — \
             `mur trace show {formation}` lists the formation's members and calls"
        ),
    )
}

pub(crate) fn run_trace_steps(
    session: Option<String>,
    workdir_arg: Option<PathBuf>,
    verbose: bool,
) -> Result<(), CliError> {
    if let Some(formation) = session
        .as_deref()
        .filter(|arg| arg.starts_with(FORMATION_ID_PREFIX))
    {
        return Err(steps_refuses_a_formation(formation));
    }
    let workdir = workdir_arg.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("workdir")
    });
    let path = resolve_session(session, &workdir)?;
    let records = parse_trace_records(&path)?;
    if records.is_empty() {
        return Err(CliError::new(
            E_TRC_001,
            format!(
                "{}: trace file is empty (incomplete or zero-event session)",
                path.display()
            ),
        ));
    }

    // A trace carrying no `event_id` on any line has no tree to walk, so it renders flat.
    if records.iter().any(|r| r.identity.event_id.is_some()) {
        print_steps_tree(&records, verbose);
    } else {
        print_steps_flat(&records, verbose);
    }
    Ok(())
}

/// The dependency edges a plan step waited on, as they read on its `steps` row. Empty for a step
/// that depends on nothing.
fn fmt_depends_on(depends_on: &[String]) -> String {
    if depends_on.is_empty() {
        String::new()
    } else {
        format!("  after {}", depends_on.join(", "))
    }
}

/// The column a `steps` tree row's own detail starts in, after the event type that opens it.
const STEPS_KIND_WIDTH: usize = 11;

/// One row of the `steps` tree, or `None` for a line the tree does not render — its children
/// (it has none) would hang off its own parent.
fn steps_row(record: &TraceRecord, verbose: bool) -> Option<String> {
    // Every row but a turn's own opens with the event type it came from, padded so the rows
    // under one turn line up; a name past the column keeps a single separating space.
    let kind = |name: &str| {
        if name.len() >= STEPS_KIND_WIDTH {
            format!("{name} ")
        } else {
            format!("{name:<STEPS_KIND_WIDTH$}")
        }
    };
    Some(match &record.event {
        TraceEvent::TaskStart(e) => {
            let provenance = match (e.origin.is_empty(), e.trust.is_empty()) {
                (true, true) => String::new(),
                (false, false) => format!("{}/{}", e.origin, e.trust),
                (false, true) => e.origin.clone(),
                (true, false) => e.trust.clone(),
            };
            let lane = if e.lane.is_empty() {
                String::new()
            } else {
                format!("lane {}", e.lane)
            };
            let delegation = match &e.delegation_id {
                Some(id) if !id.is_empty() => format!("delegation {id}"),
                _ => String::new(),
            };
            let annotations: Vec<&str> = [
                e.source.as_str(),
                provenance.as_str(),
                lane.as_str(),
                delegation.as_str(),
            ]
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect();
            let annotation = if annotations.is_empty() {
                String::new()
            } else {
                format!("  ({})", annotations.join(", "))
            };
            let context = if e.context_id.is_empty() {
                String::new()
            } else {
                format!("  {}", fmt_id_short(&e.context_id, 12))
            };
            format!(
                "task {}{}{}",
                fmt_id_short(&e.task_id, 12),
                context,
                annotation
            )
        }
        TraceEvent::Inference(e) => match &e.origin {
            // A hook's completion is not a turn of the agent loop; it hangs off the turn it
            // ran inside.
            Some(origin) => match e.failure() {
                Some(failure) => format!(
                    "{}{}  {}  {}{}",
                    kind("inference"),
                    origin,
                    e.decision,
                    failure.label(),
                    failure.retry
                ),
                None => format!(
                    "{}{}  {}{}",
                    kind("inference"),
                    origin,
                    e.decision,
                    e.call_suffix()
                ),
            },
            None => {
                if let Some(failure) = e.failure() {
                    return Some(format!(
                        "turn {}  error  {}{}",
                        e.turn,
                        failure.label(),
                        failure.retry
                    ));
                }
                // A turn the provider cut off at the output cap, named on the line rather than
                // left to be read out of the raw event.
                let capped = match e.stop_reason.as_deref() {
                    Some(MAX_TOKENS_STOP_REASON) => TRUNCATED_TURN_MARKER,
                    _ => "",
                };
                // The driver choice that served the turn, for a capsule that declares
                // alternates, so a cost change between two turns can be read off the list.
                let served = match (&e.driver_choice, &e.model) {
                    (Some(choice), Some(model)) => format!("  on {choice} ({model})"),
                    (Some(choice), None) => format!("  on {choice}"),
                    _ => String::new(),
                };
                let retried = e.call_suffix();
                match &e.tool_name {
                    Some(tool) => format!(
                        "turn {}  {}  {}{}{}{}",
                        e.turn, e.decision, tool, capped, served, retried
                    ),
                    None => format!(
                        "turn {}  {}{}{}{}",
                        e.turn, e.decision, capped, served, retried
                    ),
                }
            }
        },
        TraceEvent::ToolCall(e) => format!(
            "{}{}  {}  {}{}",
            kind("tool_call"),
            e.tool_name,
            fmt_dur(e.duration_ms),
            if e.status == "ok" { "✓" } else { "✗" },
            if verbose {
                e.input
                    .as_ref()
                    .map(|v| {
                        let summary = extract_input_summary(v);
                        if summary.is_empty() {
                            String::new()
                        } else {
                            format!("  {summary}")
                        }
                    })
                    .unwrap_or_default()
            } else {
                String::new()
            }
        ),
        TraceEvent::Shell(e) => format!(
            "{}{}  exit {}{}  {}",
            kind("shell"),
            e.binary.as_deref().unwrap_or("—"),
            e.exit_code,
            fmt_stopped(e.stopped.as_deref()),
            fmt_dur(e.duration_ms)
        ),
        TraceEvent::ShellDetached(e) => format!(
            "{}{}  {}  {}",
            kind("shell_detached"),
            e.binary.as_deref().unwrap_or("—"),
            fmt_id_short(&e.work_id, 12),
            e.grace_ms.map_or_else(
                || "detached".to_string(),
                |grace_ms| format!("detached after {}", fmt_dur(grace_ms))
            )
        ),
        TraceEvent::ShellCompleted(e) => format!(
            "{}{}  {}  exit {} {}{}  {}  {}",
            kind("shell_completed"),
            e.binary.as_deref().unwrap_or("—"),
            fmt_id_short(&e.work_id, 12),
            e.exit_code,
            if e.status == "ok" { "✓" } else { "✗" },
            fmt_stopped(e.stopped.as_deref()),
            fmt_dur(e.duration_ms),
            e.output_path
        ),
        TraceEvent::ShellStalled(e) => format!("{}{}", kind("shell_stalled"), e.steps_row()),
        TraceEvent::ShellAbandoned(e) => format!(
            "{}{}  {}  still running after {}  result lost",
            kind("shell_abandoned"),
            e.binary.as_deref().unwrap_or("—"),
            fmt_id_short(&e.work_id, 12),
            fmt_dur(e.running_ms)
        ),
        TraceEvent::BackgroundCommand(e) => background_command_row(e),
        TraceEvent::CodeModeInstanceStart(e) => format!(
            "{}{}  instance {}",
            kind("code_mode_instance_start"),
            e.artifact,
            e.instance
        ),
        TraceEvent::CodeModeInstanceEnd(e) => format!(
            "{}{}  instance {}  {}  {} call{}{}",
            kind("code_mode_instance_end"),
            e.artifact,
            e.instance,
            e.reason,
            e.calls,
            if e.calls == 1 { "" } else { "s" },
            e.message
                .as_deref()
                .map(|message| format!("  {message}"))
                .unwrap_or_default()
        ),
        TraceEvent::CodeModeDetach(e) => format!(
            "{}{}  instance {}  {}  after {}",
            kind("code_mode_detach"),
            e.artifact,
            e.instance,
            fmt_id_short(&e.work_id, 12),
            fmt_dur(e.after_ms)
        ),
        // Rendered only when no outcome names it: `steps_row_with` drops a paired one.
        TraceEvent::EffectStarted(e) => format!(
            "{}{}  {}  no outcome{}",
            kind("effect_started"),
            e.tool_name,
            fmt_id_short(&e.effect_id, 12),
            if verbose {
                let detail = if e.kind == "shell" {
                    e.command.clone().unwrap_or_default()
                } else {
                    e.input
                        .as_ref()
                        .map(extract_input_summary)
                        .unwrap_or_default()
                };
                if detail.is_empty() {
                    String::new()
                } else {
                    format!("  {detail}")
                }
            } else {
                String::new()
            }
        ),
        TraceEvent::EffectsUnfinished(e) => format!(
            "{}{} from {}  no outcome: {}",
            kind("effects_unfinished"),
            e.effects.len(),
            fmt_id_short(&e.from_session, 12),
            e.effects
                .iter()
                .map(|effect| fmt_id_short(&effect.effect_id, 12))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        TraceEvent::ShellLost(e) => format!(
            "{}{}  {}  detached at {}  no result, reported by {}",
            kind("shell_lost"),
            e.binary.as_deref().unwrap_or("—"),
            fmt_id_short(&e.work_id, 12),
            e.detached_at_ms,
            fmt_id_short(&e.reconciled_by_session, 12)
        ),
        TraceEvent::SkillCall(e) => format!(
            "{}{}  {}  {}{}",
            kind("skill_call"),
            e.skill_name,
            fmt_dur(e.duration_ms),
            if e.status == "ok" { "✓" } else { "✗" },
            e.untrusted_marker()
                .map(|marker| format!(" ({marker})"))
                .unwrap_or_default()
        ),
        TraceEvent::ArtifactPulled(e) => format!(
            "{}{}@{} ({}/{})",
            kind("artifact_pulled"),
            e.name,
            e.version,
            e.origin,
            e.trust
        ),
        TraceEvent::Compaction(e) => format!(
            "{}{} → {} tokens",
            kind("compaction"),
            fmt_thousands(e.tokens_before),
            fmt_thousands(e.tokens_after)
        ),
        TraceEvent::CompactionDeclined(e) => format!(
            "{}{} tokens  {}",
            kind("compaction_declined"),
            fmt_thousands(e.tokens),
            e.reason
        ),
        TraceEvent::RecordCheckFailed(e) => format!("{}{}", kind("record_check_failed"), e.row()),
        TraceEvent::ContextSeed(e) => format!(
            "{}{}  {}  {} tokens",
            kind("context_seed"),
            e.hook_name,
            e.outcome,
            fmt_thousands(e.tokens)
        ),
        TraceEvent::TaskReopened(e) => format!(
            "{}{}  reopen {}{}",
            kind("task_reopened"),
            e.hook_name,
            e.reopen_number,
            e.attempt_context
                .as_deref()
                .map(|context| format!("  {context}"))
                .unwrap_or_default()
        ),
        TraceEvent::TaskContinued(e) => format!(
            "{}continuation {}  {} member answer(s)  {} delegation outcome(s)  waited {}",
            kind("task_continued"),
            e.continuation_number,
            e.member_calls.len(),
            e.delegations.len(),
            fmt_dur(e.waited_ms)
        ),
        TraceEvent::KeepWorking(e) => format!("{}{}", kind("keep_working"), e.detail()),
        TraceEvent::DoneCheck(e) => format!("{}{}", kind("done_check"), e.detail()),
        TraceEvent::TaskCanceled(e) => format!(
            "{}{}  {}",
            kind("task_canceled"),
            e.phase,
            cancel_residue(&e.detached_work_ids, &e.delegation_ids)
        ),
        TraceEvent::TaskRejected(e) => format!(
            "{}{}  {}",
            kind("task_rejected"),
            e.cause,
            fmt_id_short(&e.task_id, 12)
        ),
        TraceEvent::FormationEnded(e) => format!("{}{}", kind("formation_ended"), e.formation_id),
        TraceEvent::SessionStatus(e) => format!(
            "{}turns {}/{}",
            kind("session_status"),
            status_value(&e.status["turns"]["used"]),
            status_value(&e.status["turns"]["cap"])
        ),
        TraceEvent::DeadlineNotice(e) => format!(
            "{}{}  {}s left",
            kind("deadline_notice"),
            e.tool_name,
            e.left_secs
        ),
        TraceEvent::DeadlineReached(e) if e.inherited() => {
            format!("{}{}  inherited", kind("deadline_reached"), e.deadline_at)
        }
        TraceEvent::DeadlineReached(e) => {
            format!("{}{}", kind("deadline_reached"), e.deadline_at)
        }
        TraceEvent::SpawnerEnded(e) => format!(
            "{}{}",
            kind("spawner_ended"),
            e.spawned_by.as_deref().unwrap_or("-")
        ),
        TraceEvent::MemberCallBusy(e) => format!(
            "{}{}  {}  offer {} turned away busy",
            kind("member_call_busy"),
            e.member,
            e.call_id,
            e.offer
        ),
        TraceEvent::MemberCallStart(e) => format!(
            "{}{}  {}  task {}",
            kind("member_call_start"),
            e.member,
            e.call_id,
            e.member_task_id
        ),
        TraceEvent::MemberCall(e) => format!(
            "{}{}  {}  {}  {}{}{}",
            kind("member_call"),
            e.member,
            e.call_id,
            e.status,
            fmt_dur(e.duration_ms),
            if e.delivered { "" } else { "  not delivered" },
            no_answer_below_note(&e.no_answer_below)
                .map(|note| format!("  {note}"))
                .unwrap_or_default()
        ),
        TraceEvent::MemberRequest(e) => format!(
            "{}{}  {}  {}{}  {}  {}",
            kind("member_request"),
            e.member.as_deref().unwrap_or("-"),
            e.call_id,
            e.outcome,
            match (&e.reason, e.http_status) {
                (Some(reason), Some(status)) => format!(" {reason}  {status}"),
                (Some(reason), None) => format!(" {reason}"),
                (None, Some(status)) => format!("  {status}"),
                (None, None) => String::new(),
            },
            fmt_dur(e.duration_ms),
            e.via_note()
        ),
        TraceEvent::TaskFailed(e) => {
            let reason: String = e.reason.chars().take(120).collect();
            format!("{}{}  {reason}", kind("task_failed"), e.cause)
        }
        TraceEvent::CallDenied(e) => format!(
            "{}{}  {}  denied by {}",
            kind("call_denied"),
            e.event,
            e.target,
            e.hook_name
        ),
        TraceEvent::ToolInputRefused(e) => format!(
            "{}{}  missing {}",
            kind("tool_input_refused"),
            e.tool_name,
            e.missing.join(", ")
        ),
        TraceEvent::InferenceRetry(e) => e.row(),
        TraceEvent::CallDeadline(e) => e.row(),
        TraceEvent::NetworkRequest(e) => e.row(),
        TraceEvent::SpendCeilingReached(e) => format!(
            "{}{}  used {} of {}  needs {}{}",
            kind("spend_ceiling_reached"),
            e.limit,
            fmt_thousands(e.used),
            fmt_thousands(e.ceiling),
            fmt_thousands(e.requested),
            e.origin
                .as_deref()
                .map(|origin| format!("  {origin}"))
                .unwrap_or_default()
        ),
        TraceEvent::ProtectedPathDenied(e) => format!(
            "{}{}  {}  rule {}",
            kind("protected_path_denied"),
            e.call,
            e.path,
            e.rule
        ),
        TraceEvent::PlanStart(e) => format!(
            "{}{}  {} step{}",
            kind("plan_start"),
            e.plan_id,
            e.step_count,
            if e.step_count == 1 { "" } else { "s" }
        ),
        TraceEvent::PlanStepStart(e) => format!(
            "{}{}  {}{}",
            kind("plan_step_start"),
            e.step_id,
            e.kind,
            fmt_depends_on(&e.depends_on)
        ),
        TraceEvent::PlanStep(e) => format!(
            "{}{}  {}  {}  {}",
            kind("plan_step"),
            e.step_id,
            e.kind,
            e.status,
            fmt_dur(e.duration_ms)
        ),
        TraceEvent::ControlChange(e) => {
            format!("{}{}", kind("control_change"), control_change_line(e, None))
        }
        TraceEvent::ControlRefused(e) => format!(
            "{}{} {}{}{}",
            kind("control_refused"),
            e.status,
            e.reason,
            e.name
                .as_deref()
                .map(|name| format!("  {name}"))
                .unwrap_or_default(),
            e.principal
                .as_deref()
                .map(|principal| format!("  by {principal}"))
                .unwrap_or_default()
        ),
        TraceEvent::ControlApplied(e) => format!(
            "{}{} = {}  turn {}  from {}",
            kind("control_applied"),
            e.name,
            e.value,
            e.turn,
            fmt_id_short(&e.change_id, 12)
        ),
        TraceEvent::ToolsRefreshed(e) => {
            format!(
                "{}{}  turn {}",
                kind("tools_refreshed"),
                e.changes(),
                e.turn
            )
        }
        TraceEvent::PlanEnd(e) => format!(
            "{}{}{}",
            kind("plan_end"),
            e.outcome,
            match &e.failed_step {
                Some(step) => format!("  failed at {step}"),
                None => String::new(),
            }
        ),
        _ => return None,
    })
}

/// [`steps_row`], except that an `effect_started` some outcome line names renders no row: its
/// `tool_call` (or `skill_call`) row already says how the call ended.
fn steps_row_with(
    record: &TraceRecord,
    verbose: bool,
    finished_effects: &HashSet<&str>,
) -> Option<String> {
    match &record.event {
        TraceEvent::EffectStarted(e) if finished_effects.contains(e.effect_id.as_str()) => None,
        _ => steps_row(record, verbose),
    }
}

/// The `effect_id`s some `tool_call`, `skill_call` or `shell` line names: the journaled calls that
/// recorded an outcome.
fn finished_effect_ids(records: &[TraceRecord]) -> HashSet<&str> {
    records
        .iter()
        .filter_map(|record| match &record.event {
            TraceEvent::ToolCall(e) => e.effect_id.as_deref(),
            TraceEvent::SkillCall(e) => e.effect_id.as_deref(),
            TraceEvent::Shell(e) => e.effect_id.as_deref(),
            _ => None,
        })
        .collect()
}

/// Render the session → task → turn tree by following `parent_id`, one indent level per
/// rendered ancestor, in file order within each parent.
fn print_steps_tree(records: &[TraceRecord], verbose: bool) {
    let mut session_id = String::new();
    let mut tasks = 0usize;
    let mut turns = 0usize;
    // `event_id` → index, and `task_id` → the index of that task's `task_start`, which is
    // how a turn-level line whose `parent_id` names nothing in this file is still attributed.
    let mut by_event_id: HashMap<&str, usize> = HashMap::new();
    let mut task_nodes: HashMap<&str, usize> = HashMap::new();
    for (i, record) in records.iter().enumerate() {
        if let Some(id) = &record.identity.event_id {
            by_event_id.insert(id.as_str(), i);
        }
        match &record.event {
            TraceEvent::SessionStart(e) => session_id = e.session_id.clone(),
            TraceEvent::TaskStart(e) => {
                tasks += 1;
                task_nodes.insert(e.task_id.as_str(), i);
            }
            TraceEvent::Inference(e) if e.is_steps_turn() => turns += 1,
            _ => {}
        }
    }

    let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
    let mut roots: Vec<usize> = Vec::new();
    for (i, record) in records.iter().enumerate() {
        let parent = record
            .identity
            .parent_id
            .as_deref()
            .and_then(|pid| by_event_id.get(pid).copied())
            .or_else(|| {
                record
                    .identity
                    .task_id
                    .as_deref()
                    .and_then(|tid| task_nodes.get(tid).copied())
                    .filter(|&t| t != i)
            });
        match parent {
            Some(p) => children.entry(p).or_default().push(i),
            None => roots.push(i),
        }
    }

    let task_note = match tasks {
        0 => String::new(),
        1 => "1 task, ".to_string(),
        n => format!("{n} tasks, "),
    };
    capsule_runtime::report_println!(
        "Session {}  ({}{} turn{})",
        session_id,
        task_note,
        turns,
        if turns == 1 { "" } else { "s" }
    );

    let finished_effects = finished_effect_ids(records);
    for root in roots {
        walk_steps_tree(records, &children, &finished_effects, root, 0, verbose);
    }
    capsule_runtime::report_println!();
}

fn walk_steps_tree(
    records: &[TraceRecord],
    children: &HashMap<usize, Vec<usize>>,
    finished_effects: &HashSet<&str>,
    index: usize,
    depth: usize,
    verbose: bool,
) {
    let child_depth = match steps_row_with(&records[index], verbose, finished_effects) {
        Some(row) => {
            if matches!(records[index].event, TraceEvent::TaskStart(_)) {
                capsule_runtime::report_println!();
            }
            capsule_runtime::report_println!("{}{}", "  ".repeat(depth), row);
            depth + 1
        }
        // A line the tree does not render — `session_start` itself, and the session-level
        // records `mur trace show` covers — leaves its children at its own depth.
        None => depth,
    };
    if let Some(kids) = children.get(&index) {
        for &child in kids {
            walk_steps_tree(
                records,
                children,
                finished_effects,
                child,
                child_depth,
                verbose,
            );
        }
    }
}

/// The turn-per-row table `steps` prints for a trace carrying no identity fields.
fn print_steps_flat(records: &[TraceRecord], verbose: bool) {
    let mut session_id = String::new();
    let mut inferences: Vec<(u32, String, Option<String>)> = Vec::new();
    let mut tool_durations: HashMap<u32, u64> = HashMap::new();
    let mut tool_inputs: HashMap<u32, String> = HashMap::new();

    for record in records {
        match &record.event {
            TraceEvent::SessionStart(e) => session_id = e.session_id.clone(),
            TraceEvent::Inference(e) => {
                inferences.push((e.turn, e.decision.clone(), e.tool_name.clone()));
            }
            TraceEvent::ToolCall(e) => {
                tool_durations.entry(e.turn).or_insert(e.duration_ms);
                if verbose {
                    if let Some(input) = &e.input {
                        let summary = extract_input_summary(input);
                        if !summary.is_empty() {
                            tool_inputs.entry(e.turn).or_insert(summary);
                        }
                    }
                }
            }
            TraceEvent::SkillCall(e) => {
                tool_durations.entry(e.turn).or_insert(e.duration_ms);
            }
            _ => {}
        }
    }

    let n = inferences.len();
    capsule_runtime::report_println!(
        "Session {}  ({} turn{})",
        session_id,
        n,
        if n == 1 { "" } else { "s" }
    );
    capsule_runtime::report_println!();

    // Build rows first so we can compute max tool name width for alignment.
    let rows: Vec<(u32, String, String, String, String)> = inferences
        .iter()
        .map(|(turn, decision, tool_name)| {
            let tool_display = tool_name.as_deref().unwrap_or("—").to_string();
            let dur_str = match tool_durations.get(turn) {
                Some(&ms) => fmt_dur(ms),
                None => "—".to_string(),
            };
            let input_summary = if verbose {
                tool_inputs.get(turn).cloned().unwrap_or_default()
            } else {
                String::new()
            };
            (
                *turn,
                decision.clone(),
                tool_display,
                dur_str,
                input_summary,
            )
        })
        .collect();

    let max_tool_width = rows
        .iter()
        .map(|(_, _, t, _, _)| t.chars().count())
        .max()
        .unwrap_or(0)
        .max(12);

    for (turn, decision, tool_display, dur_str, input_summary) in &rows {
        let tool_padded = format!("{:<width$}", tool_display, width = max_tool_width);
        if verbose && !input_summary.is_empty() {
            capsule_runtime::report_println!(
                "  {:<3}{:<13}{}{:<5}   {}",
                turn,
                decision,
                tool_padded,
                dur_str,
                input_summary
            );
        } else {
            capsule_runtime::report_println!(
                "  {:<3}{:<13}{}{}",
                turn,
                decision,
                tool_padded,
                dur_str
            );
        }
    }

    capsule_runtime::report_println!();
}

fn extract_input_summary(v: &serde_json::Value) -> String {
    fn first_string(v: &serde_json::Value) -> Option<&str> {
        match v {
            serde_json::Value::String(s) => Some(s.as_str()),
            serde_json::Value::Object(m) => m.values().find_map(first_string),
            serde_json::Value::Array(a) => a.iter().find_map(first_string),
            _ => None,
        }
    }
    match first_string(v) {
        None => String::new(),
        Some(s) => {
            let end = s.char_indices().nth(60).map(|(i, _)| i);
            match end {
                Some(i) => format!("\"{}…\"", &s[..i]),
                None => format!("\"{}\"", s),
            }
        }
    }
}

fn print_session_block(m: &TraceMetrics) {
    capsule_runtime::report_println!(
        "Session {}  {}  {} turn{}",
        fmt_session_short(&m.session_id),
        fmt_dur(m.duration_ms),
        m.total_turns,
        if m.total_turns == 1 { "" } else { "s" }
    );
    capsule_runtime::report_println!();

    if m.tool_error > 0 {
        capsule_runtime::report_println!(
            "  {:<14} {}  ({} ok, {} error)",
            "Tool calls:",
            m.total_tool_calls,
            m.tool_ok,
            m.tool_error
        );
    } else {
        capsule_runtime::report_println!("  {:<14} {}", "Tool calls:", m.total_tool_calls);
    }

    if m.total_shell_calls > 0 {
        capsule_runtime::report_println!(
            "  {:<14} {}  exit codes: {}",
            "Shell calls:",
            m.total_shell_calls,
            fmt_exit_codes(&m.shell_exit_codes)
        );
    }

    if !m.redundant_calls.is_empty() {
        capsule_runtime::report_println!("  Redundant calls: {}", m.redundant_calls.len());
    }

    if let Some(avg_tool) = m.avg_tool_latency_ms() {
        let shell_part = m
            .avg_shell_latency_ms()
            .map(|v| format!("  shell {}", fmt_dur(v as u64)))
            .unwrap_or_default();
        capsule_runtime::report_println!(
            "  {:<14} tool {}{}",
            "Avg latency:",
            fmt_dur(avg_tool as u64),
            shell_part
        );
    }

    capsule_runtime::report_println!();
}

// ── Diff ──────────────────────────────────────────────────────────────────────

fn delta_u64(a: u64, b: u64, lower_is_better: bool) -> String {
    if a == b {
        return "=".to_string();
    }
    let diff = b as i64 - a as i64;
    let indicator = if lower_is_better {
        if diff < 0 {
            " (B better)"
        } else {
            " (A better)"
        }
    } else if diff > 0 {
        " (B better)"
    } else {
        " (A better)"
    };
    format!("{:+}{}", diff, indicator)
}

fn delta_ms(a_ms: u64, b_ms: u64) -> String {
    if a_ms == b_ms {
        return "=".to_string();
    }
    let diff = b_ms as i64 - a_ms as i64;
    let abs_diff = diff.unsigned_abs();
    let indicator = if diff < 0 {
        " (B better)"
    } else {
        " (A better)"
    };
    let sign = if diff < 0 { "-" } else { "+" };
    format!("{}{}{}", sign, fmt_dur(abs_diff), indicator)
}

fn delta_f(a: f64, b: f64, lower_is_better: bool) -> String {
    let diff = b - a;
    if diff.abs() < 0.05 {
        return "=".to_string();
    }
    let indicator = if lower_is_better {
        if diff < 0.0 {
            " (B better)"
        } else {
            " (A better)"
        }
    } else if diff > 0.0 {
        " (B better)"
    } else {
        " (A better)"
    };
    format!("{:+.1}{}", diff, indicator)
}

fn print_diff(a: &TraceMetrics, b: &TraceMetrics) {
    const COL: usize = 22;
    const VAL: usize = 16;

    capsule_runtime::report_println!(
        "{:<COL$} {:<VAL$} {:<VAL$} Delta",
        "Metric",
        "Run A",
        "Run B"
    );
    capsule_runtime::report_println!(
        "{} {} {} {}",
        "─".repeat(COL),
        "─".repeat(VAL),
        "─".repeat(VAL),
        "─".repeat(26)
    );

    macro_rules! row {
        ($label:expr, $va:expr, $vb:expr, $delta:expr) => {
            capsule_runtime::report_println!(
                "{:<COL$} {:<VAL$} {:<VAL$} {}",
                $label,
                $va.to_string(),
                $vb.to_string(),
                $delta
            );
        };
    }

    row!(
        "turns",
        a.total_turns,
        b.total_turns,
        delta_u64(a.total_turns as u64, b.total_turns as u64, true)
    );
    row!(
        "duration",
        fmt_dur(a.duration_ms),
        fmt_dur(b.duration_ms),
        delta_ms(a.duration_ms, b.duration_ms)
    );
    row!(
        "input tokens",
        fmt_thousands(a.total_input_tokens),
        fmt_thousands(b.total_input_tokens),
        delta_u64(a.total_input_tokens, b.total_input_tokens, true)
    );
    row!(
        "output tokens",
        fmt_thousands(a.total_output_tokens),
        fmt_thousands(b.total_output_tokens),
        delta_u64(a.total_output_tokens, b.total_output_tokens, true)
    );

    let ai = a.avg_input_per_turn().unwrap_or(0.0);
    let bi = b.avg_input_per_turn().unwrap_or(0.0);
    row!(
        "input/turn (avg)",
        format!("{:.0}", ai),
        format!("{:.0}", bi),
        delta_f(ai, bi, true)
    );

    let ao = a.avg_output_per_turn().unwrap_or(0.0);
    let bo = b.avg_output_per_turn().unwrap_or(0.0);
    row!(
        "output/turn (avg)",
        format!("{:.0}", ao),
        format!("{:.0}", bo),
        delta_f(ao, bo, true)
    );

    row!(
        "tool calls",
        a.total_tool_calls,
        b.total_tool_calls,
        delta_u64(a.total_tool_calls as u64, b.total_tool_calls as u64, true)
    );

    let ar = a
        .tool_success_rate()
        .map(|r| format!("{:.1}%", r))
        .unwrap_or_else(|| "—".to_string());
    let br = b
        .tool_success_rate()
        .map(|r| format!("{:.1}%", r))
        .unwrap_or_else(|| "—".to_string());
    let rate_delta = match (a.tool_success_rate(), b.tool_success_rate()) {
        (Some(av), Some(bv)) => delta_f(av, bv, false),
        _ => "—".to_string(),
    };
    row!("tool success rate", ar, br, rate_delta);

    let al = fmt_opt_dur(a.avg_tool_latency_ms());
    let bl = fmt_opt_dur(b.avg_tool_latency_ms());
    let tool_lat_delta = match (a.avg_tool_latency_ms(), b.avg_tool_latency_ms()) {
        (Some(av), Some(bv)) => delta_ms(av as u64, bv as u64),
        _ => "—".to_string(),
    };
    row!("avg tool latency", al, bl, tool_lat_delta);

    row!(
        "skill calls",
        a.total_skill_calls(),
        b.total_skill_calls(),
        delta_u64(
            a.total_skill_calls() as u64,
            b.total_skill_calls() as u64,
            true
        )
    );

    row!(
        "shell calls",
        a.total_shell_calls,
        b.total_shell_calls,
        delta_u64(a.total_shell_calls as u64, b.total_shell_calls as u64, true)
    );

    let asl = fmt_opt_dur(a.avg_shell_latency_ms());
    let bsl = fmt_opt_dur(b.avg_shell_latency_ms());
    let shell_lat_delta = match (a.avg_shell_latency_ms(), b.avg_shell_latency_ms()) {
        (Some(av), Some(bv)) => delta_ms(av as u64, bv as u64),
        _ => "—".to_string(),
    };
    row!("avg shell latency", asl, bsl, shell_lat_delta);

    let ac = match &a.compaction {
        None => "none".to_string(),
        Some(c) => format!("turn {}", c.turn),
    };
    let bc = match &b.compaction {
        None => "none".to_string(),
        Some(c) => format!("turn {}", c.turn),
    };
    row!("compaction", ac, bc, "—");

    row!(
        "exit status",
        a.exit_status.as_str(),
        b.exit_status.as_str(),
        "—"
    );
}

/// The Turns section's lines for every failed call, in trace order: the turn, the hook that made
/// it, its code and status, then its error, cut to [`FAILED_CALL_ERROR_CHARS`], on a line of its
/// own under the value column.
fn failed_call_lines(records: &[InferenceRecord]) -> Vec<String> {
    let mut lines = Vec::new();
    for rec in records {
        let Some(failure) = &rec.failure else {
            continue;
        };
        let origin = rec
            .origin
            .as_deref()
            .map(|origin| format!("{origin}  "))
            .unwrap_or_default();
        lines.push(format!(
            "failed:     turn {}  {origin}{}{}",
            rec.turn,
            failure.label(),
            failure.retry
        ));
        let mut error: String = failure
            .error
            .chars()
            .take(FAILED_CALL_ERROR_CHARS)
            .collect();
        if failure.error.chars().count() > FAILED_CALL_ERROR_CHARS {
            error.push('…');
        }
        if !error.is_empty() {
            lines.push(format!("            {error}"));
        }
    }
    lines
}

/// The agent loop's own turns that recorded wire hashes, in file order.
fn hashed_turns(m: &TraceMetrics) -> Vec<&InferenceRecord> {
    m.inference_records
        .iter()
        .filter(|rec| rec.is_agent_loop() && rec.has_hashes())
        .collect()
}

/// One run's answer for a piece that is fixed across the session, and the turn (if any) that
/// changed it mid-run.
fn prefix_piece<'a>(
    turns: &[&'a InferenceRecord],
    pick: fn(&'a InferenceRecord) -> Option<&'a String>,
) -> (Option<&'a String>, Option<(u32, &'a String)>) {
    let mut first: Option<&String> = None;
    let mut changed: Option<(u32, &String)> = None;
    for rec in turns {
        let Some(value) = pick(rec) else { continue };
        match first {
            None => first = Some(value),
            Some(seen) if seen != value && changed.is_none() => {
                changed = Some((rec.turn, value));
            }
            _ => {}
        }
    }
    (first, changed)
}

/// Render one fixed-across-the-session piece: what each run recorded, and whether they agree.
fn print_prefix_line(label: &str, a: Option<&String>, b: Option<&String>) {
    let body = match (a, b) {
        (Some(x), Some(y)) if x == y => format!("{:<10} {}", "identical", fmt_sha_short(x)),
        (Some(x), Some(y)) => format!(
            "{:<10} A {}  B {}",
            "differs",
            fmt_sha_short(x),
            fmt_sha_short(y)
        ),
        (Some(x), None) => format!("{:<10} A {}  B not recorded", "only in A", fmt_sha_short(x)),
        (None, Some(y)) => format!("{:<10} A not recorded  B {}", "only in B", fmt_sha_short(y)),
        (None, None) => format!("{:<10}", "not recorded"),
    };
    capsule_runtime::report_println!("{:<15}{}", label, body);
}

/// Where two runs' prompts stopped agreeing — the answer to "why did my cache miss".
///
/// Divergence has no polarity: neither run is better for having a longer or shorter agreeing
/// prefix, so no `(A better)`/`(B better)` marker appears anywhere in this section.
fn print_prefix_divergence(a: &TraceMetrics, b: &TraceMetrics) {
    capsule_runtime::report_println!();
    capsule_runtime::report_println!("── Prefix divergence ────────────────────────────");

    let turns_a = hashed_turns(a);
    let turns_b = hashed_turns(b);
    // Nothing to compare: `trace.capture: none` writes no hashes at all, which is a different
    // record from a session that recorded hashes and stored no bodies.
    match (turns_a.is_empty(), turns_b.is_empty()) {
        (true, true) => {
            capsule_runtime::report_println!(
                "runs A and B recorded no content hashes — both ran under trace.capture: none"
            );
            return;
        }
        (true, false) => {
            capsule_runtime::report_println!(
                "run A recorded no content hashes — it ran under trace.capture: none"
            );
            return;
        }
        (false, true) => {
            capsule_runtime::report_println!(
                "run B recorded no content hashes — it ran under trace.capture: none"
            );
            return;
        }
        (false, false) => {}
    }

    let (sys_a, sys_changed_a) = prefix_piece(&turns_a, |rec| rec.system_sha.as_ref());
    let (sys_b, sys_changed_b) = prefix_piece(&turns_b, |rec| rec.system_sha.as_ref());
    print_prefix_line("system prompt:", sys_a, sys_b);
    let (tools_a, _) = prefix_piece(&turns_a, |rec| rec.tools_sha.as_ref());
    let (tools_b, _) = prefix_piece(&turns_b, |rec| rec.tools_sha.as_ref());
    print_prefix_line("tool schemas:", tools_a, tools_b);
    for (run, changed) in [("A", sys_changed_a), ("B", sys_changed_b)] {
        if let Some((turn, sha)) = changed {
            capsule_runtime::report_println!(
                "note:          run {} changes its system prompt at turn {} ({})",
                run,
                turn,
                fmt_sha_short(sha)
            );
        }
    }

    // Messages are paired by turn and compared element-wise: the first unequal position is
    // where the shared prefix — and any provider-side cache hit resting on it — ends.
    let turn_numbers: BTreeSet<u32> = turns_a
        .iter()
        .chain(turns_b.iter())
        .map(|rec| rec.turn)
        .collect();
    for turn in turn_numbers {
        let in_a = turns_a.iter().find(|rec| rec.turn == turn);
        let in_b = turns_b.iter().find(|rec| rec.turn == turn);
        let line = match (in_a, in_b) {
            (Some(ra), Some(rb)) => {
                let (ma, mb) = (&ra.message_shas, &rb.message_shas);
                match ma.iter().zip(mb.iter()).position(|(x, y)| x != y) {
                    Some(i) => format!(
                        "diverges at message {i}  A {}  B {}",
                        fmt_sha_short(&ma[i]),
                        fmt_sha_short(&mb[i])
                    ),
                    // Equal as far as both go: one array being a prefix of the other diverges
                    // at the shorter one's length, where a message exists in only one run.
                    None if ma.len() == mb.len() => {
                        format!(
                            "identical  ({} message{})",
                            ma.len(),
                            if ma.len() == 1 { "" } else { "s" }
                        )
                    }
                    None => format!(
                        "diverges at message {}  (A has {} messages, B has {})",
                        ma.len().min(mb.len()),
                        ma.len(),
                        mb.len()
                    ),
                }
            }
            (Some(_), None) => "only in run A".to_string(),
            (None, Some(_)) => "only in run B".to_string(),
            (None, None) => continue,
        };
        capsule_runtime::report_println!("turn {}:  {}", turn, line);
    }
}

pub(crate) fn run_trace_diff(
    before: Option<String>,
    after: Option<String>,
    workdir_arg: Option<PathBuf>,
) -> Result<(), CliError> {
    let (before, after) = match (before, after) {
        (None, None) => ("@2".to_string(), "@1".to_string()),
        (Some(b), Some(a)) => (b, a),
        _ => {
            return Err(CliError::new(
                E_TRC_002,
                "mur trace diff expects 0 or 2 arguments, got 1. Usage: mur trace diff [<before> <after>]",
            ));
        }
    };

    let workdir = workdir_arg.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("workdir")
    });

    let result_a = resolve_diff_arg(&before, &workdir, "before");
    let result_b = resolve_diff_arg(&after, &workdir, "after");

    let (path_a, path_b) = match (result_a, result_b) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(ea), Err(eb)) => {
            return Err(CliError::new(
                E_TRC_002,
                format!("{}\n{}", ea.message, eb.message),
            ));
        }
        (Err(e), _) | (_, Err(e)) => return Err(e),
    };

    let (ma, _) = load_metrics(&path_a)?;
    let (mb, _) = load_metrics(&path_b)?;
    print_diff(&ma, &mb);
    print_prefix_divergence(&ma, &mb);
    Ok(())
}

// ── Report ────────────────────────────────────────────────────────────────────

struct RunStats {
    turns: f64,
    duration_ms: f64,
    input_tokens: f64,
    output_tokens: f64,
    tool_calls: f64,
    tool_success_rate: Option<f64>,
    shell_calls: f64,
    redundant_calls: f64,
    exit_status: String,
}

fn stat_mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn stat_stddev(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let m = stat_mean(values);
    let variance = values.iter().map(|v| (v - m).powi(2)).sum::<f64>() / values.len() as f64;
    variance.sqrt()
}

fn stat_min(values: &[f64]) -> f64 {
    values.iter().cloned().fold(f64::INFINITY, f64::min)
}

fn stat_max(values: &[f64]) -> f64 {
    values.iter().cloned().fold(f64::NEG_INFINITY, f64::max)
}

fn print_stat_row(label: &str, values: &[f64], format_fn: &dyn Fn(f64) -> String) {
    const COL: usize = 22;
    const VAL: usize = 14;
    capsule_runtime::report_println!(
        "{:<COL$} {:<VAL$} {:<VAL$} {:<VAL$} {}",
        label,
        format_fn(stat_mean(values)),
        format_fn(stat_stddev(values)),
        format_fn(stat_min(values)),
        format_fn(stat_max(values))
    );
}

fn print_report(workdir: &Path, stats: &[RunStats]) {
    capsule_runtime::report_println!("Sessions: {}  ({})", stats.len(), workdir.display());
    capsule_runtime::report_println!();

    const COL: usize = 22;
    const VAL: usize = 14;
    capsule_runtime::report_println!(
        "{:<COL$} {:<VAL$} {:<VAL$} {:<VAL$} Max",
        "Metric",
        "Mean",
        "StdDev",
        "Min"
    );
    capsule_runtime::report_println!(
        "{} {} {} {} {}",
        "─".repeat(COL),
        "─".repeat(VAL),
        "─".repeat(VAL),
        "─".repeat(VAL),
        "─".repeat(VAL)
    );

    let turns: Vec<f64> = stats.iter().map(|s| s.turns).collect();
    let durations: Vec<f64> = stats.iter().map(|s| s.duration_ms).collect();
    let inputs: Vec<f64> = stats.iter().map(|s| s.input_tokens).collect();
    let outputs: Vec<f64> = stats.iter().map(|s| s.output_tokens).collect();
    let tools: Vec<f64> = stats.iter().map(|s| s.tool_calls).collect();
    let shells: Vec<f64> = stats.iter().map(|s| s.shell_calls).collect();
    let redundants: Vec<f64> = stats.iter().map(|s| s.redundant_calls).collect();
    let success_rates: Vec<f64> = stats.iter().filter_map(|s| s.tool_success_rate).collect();

    print_stat_row("turns", &turns, &|v| format!("{:.1}", v));
    print_stat_row("duration (ms)", &durations, &|v| fmt_thousands(v as u64));
    print_stat_row("input tokens", &inputs, &|v| fmt_thousands(v as u64));
    print_stat_row("output tokens", &outputs, &|v| fmt_thousands(v as u64));
    print_stat_row("tool calls", &tools, &|v| format!("{:.1}", v));
    if !success_rates.is_empty() {
        print_stat_row("tool success (%)", &success_rates, &|v| format!("{:.1}", v));
    }
    print_stat_row("shell calls", &shells, &|v| format!("{:.1}", v));
    print_stat_row("redundant calls", &redundants, &|v| format!("{:.1}", v));

    capsule_runtime::report_println!();
    capsule_runtime::report_println!("Exit status:");
    let mut exit_dist: HashMap<String, usize> = HashMap::new();
    for s in stats {
        *exit_dist.entry(s.exit_status.clone()).or_insert(0) += 1;
    }
    let total = stats.len();
    let mut sorted: Vec<(&String, &usize)> = exit_dist.iter().collect();
    sorted.sort_by_key(|(k, _)| k.as_str());
    for (status, count) in &sorted {
        capsule_runtime::report_println!(
            "  {:<24} {}  ({:.1}%)",
            status,
            count,
            100.0 * **count as f64 / total as f64
        );
    }
}

pub(crate) fn run_trace_report(
    sessions: Vec<String>,
    last: Option<usize>,
    since: Option<String>,
    workdir_arg: Option<PathBuf>,
) -> Result<(), CliError> {
    if !sessions.is_empty() && (last.is_some() || since.is_some()) {
        let flag = if since.is_some() { "--since" } else { "--last" };
        return Err(CliError::new(
            E_TRC_002,
            format!("{flag} cannot be combined with explicit session arguments"),
        ));
    }
    if let Some(0) = last {
        return Err(CliError::new(E_TRC_002, "--last must be at least 1"));
    }

    let workdir = workdir_arg.unwrap_or_else(|| {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("workdir")
    });

    let trace_paths: Vec<PathBuf> = if sessions.is_empty() {
        if !workdir.exists() || !workdir.is_dir() {
            return Err(CliError::new(
                E_IO_001,
                format!("workdir not found: {}", workdir.display()),
            ));
        }
        let group = session_address::records_group(&workdir)?;
        let mut entries = ses_entries(&group)?;
        if entries.is_empty() {
            return Err(CliError::new(
                E_TRC_002,
                format!(
                    "no sessions found in workdir at {} (records in {})",
                    workdir.display(),
                    group.display()
                ),
            ));
        }
        entries.sort();

        if let Some(since_str) = &since {
            let duration_ms = parse_since(since_str)?;
            let now_ms = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;
            let cutoff_ms = now_ms.saturating_sub(duration_ms);
            entries.retain(|e| {
                capsule_runtime::retention::session_id_timestamp_ms(e)
                    .map(|ts| ts >= cutoff_ms)
                    .unwrap_or(false)
            });
            if entries.is_empty() {
                return Err(CliError::new(
                    E_TRC_002,
                    format!(
                        "no sessions matched --since {} in workdir at {}",
                        since_str,
                        workdir.display()
                    ),
                ));
            }
        }

        if let Some(n) = last {
            let skip = entries.len().saturating_sub(n);
            entries = entries.into_iter().skip(skip).collect();
        }

        entries
            .into_iter()
            .map(|e| group.join(e).join("trace.jsonl"))
            .collect()
    } else {
        sessions
            .into_iter()
            .map(|s| resolve_session(Some(s), &workdir))
            .collect::<Result<Vec<_>, _>>()?
    };

    let mut session_metrics: Vec<TraceMetrics> = Vec::new();
    let mut all_task_metrics: Vec<TaskMetrics> = Vec::new();
    let mut skipped = 0usize;
    for path in &trace_paths {
        match load_metrics(path) {
            Ok((m, tasks)) => {
                session_metrics.push(m);
                if tasks.len() > 1 {
                    all_task_metrics.extend(tasks);
                }
            }
            // Empty or mid-run sessions are common in a live workdir; skip them.
            Err(e) if e.code == E_TRC_001 => skipped += 1,
            Err(e) => return Err(e),
        }
    }

    if session_metrics.is_empty() {
        return Err(CliError::new(
            E_TRC_001,
            "no complete sessions to report — all traces are empty or incomplete",
        ));
    }
    if skipped > 0 {
        capsule_runtime::report_eprintln!("note: skipped {} incomplete session(s)", skipped);
    }

    for m in &session_metrics {
        print_session_block(m);
    }

    let run_stats: Vec<RunStats> = session_metrics
        .iter()
        .map(|m| RunStats {
            turns: m.total_turns as f64,
            duration_ms: m.duration_ms as f64,
            input_tokens: m.total_input_tokens as f64,
            output_tokens: m.total_output_tokens as f64,
            tool_calls: m.total_tool_calls as f64,
            tool_success_rate: m.tool_success_rate(),
            shell_calls: m.total_shell_calls as f64,
            redundant_calls: m.redundant_calls.len() as f64,
            exit_status: m.exit_status.clone(),
        })
        .collect();

    print_report(&workdir, &run_stats);

    if !all_task_metrics.is_empty() {
        capsule_runtime::report_println!();
        capsule_runtime::report_println!(
            "── Per-task averages (multi-task sessions only) ──────────────"
        );
        const COL: usize = 22;
        const VAL: usize = 14;
        capsule_runtime::report_println!(
            "{:<COL$} {:<VAL$} {:<VAL$} {:<VAL$} Max",
            "Metric",
            "Mean",
            "StdDev",
            "Min"
        );
        capsule_runtime::report_println!(
            "{} {} {} {} {}",
            "─".repeat(COL),
            "─".repeat(VAL),
            "─".repeat(VAL),
            "─".repeat(VAL),
            "─".repeat(VAL)
        );
        let task_turns: Vec<f64> = all_task_metrics.iter().map(|t| t.turns as f64).collect();
        let task_inputs: Vec<f64> = all_task_metrics
            .iter()
            .map(|t| t.input_tokens as f64)
            .collect();
        let task_outputs: Vec<f64> = all_task_metrics
            .iter()
            .map(|t| t.output_tokens as f64)
            .collect();
        let task_durations: Vec<f64> = all_task_metrics
            .iter()
            .map(|t| t.duration_ms as f64)
            .collect();
        print_stat_row("task turns", &task_turns, &|v| format!("{:.1}", v));
        print_stat_row("task input tokens", &task_inputs, &|v| {
            fmt_thousands(v as u64)
        });
        print_stat_row("task output tokens", &task_outputs, &|v| {
            fmt_thousands(v as u64)
        });
        print_stat_row("task duration (ms)", &task_durations, &|v| {
            fmt_thousands(v as u64)
        });
        capsule_runtime::report_println!("Tasks: {}", all_task_metrics.len());
    }

    Ok(())
}

// ── List ──────────────────────────────────────────────────────────────────────

/// A full `ses_` id, never abbreviated, so it can be copied into the next command.
const LIST_SESSION_WIDTH: usize = 36;
/// RFC 3339 UTC to the millisecond, `2026-10-17T09:12:44.123Z`.
const LIST_STARTED_WIDTH: usize = 24;
/// `running` or `ended`.
const LIST_STATUS_WIDTH: usize = 7;

/// `mur trace list --json`: a stable interface. Keys keep their names, types and meanings and
/// serialize in declaration order; a key may be added, never removed or renamed.
#[derive(Debug, serde::Serialize)]
struct SessionListing {
    /// The workdir root that was read, absolute.
    workdir_root: String,
    /// [`session_address::records_group`] of `workdir_root`, which may not exist.
    records_group: String,
    /// Most recent first: entry `i` is the session `@(i+1)` names.
    sessions: Vec<ListedSession>,
}

/// One session directory in [`SessionListing::records_group`].
#[derive(Debug, serde::Serialize)]
struct ListedSession {
    session_id: String,
    /// `<records_group>/<session_id>`, the form `mur run --resume` takes.
    records_dir: String,
    /// The mint time the session id carries, RFC 3339 UTC to the millisecond.
    started_at: Option<String>,
    /// [`scan_trace_head`]'s answer; `None` for no task, no trace, or a torn line before
    /// the first task.
    context_id: Option<String>,
    /// A record in `~/.murmur/running` names this session and its process is alive, or alive
    /// with an unreadable start time.
    running: bool,
}

/// List the sessions of the workdir root `workdir` (default `./workdir`), most recent first, as
/// a table or, with `json`, as one [`SessionListing`].
///
/// A root that no longer exists is read like any other: its records outlive it. The checks run
/// in a fixed order, and a failure prints nothing on stdout: `HOME` unusable is `E-IO-004`, a
/// records group or trace that cannot be read is `E-IO-003`, and a `~/.murmur/running` that
/// cannot be listed is `E-RUN-028`, so a machine is never reported as running nothing when that
/// could not be told.
///
/// Writes, creates, prunes and signals nothing: the running records are read with
/// [`running::scan`] and judged by [`running::process_state`] alone, with no door probe.
pub(crate) fn run_trace_list(workdir: Option<PathBuf>, json: bool) -> Result<(), CliError> {
    let root = workdir.unwrap_or_else(|| PathBuf::from("workdir"));
    let group = session_address::records_group(&root)?;
    let root = std::path::absolute(&root).map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("cannot make {} absolute: {e}", root.display()),
        )
    })?;
    let names = session_address::sessions_newest_first(&group)?;
    let scan = running::running_dir_location()
        .and_then(|dir| running::scan(&dir))
        .map_err(|reason| records_unreadable(&reason))?;

    let mut sessions = Vec::with_capacity(names.len());
    for session_id in names {
        let records_dir = group.join(&session_id);
        let context_id = match scan_trace_head(&records_dir.join("trace.jsonl")) {
            Ok((_, FirstTaskContext::Found(context_id))) => Some(context_id),
            Ok((_, FirstTaskContext::NoTask | FirstTaskContext::Torn { .. })) => None,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(trace_read_error(&records_dir.join("trace.jsonl"), &e)),
        };
        let running = running_record(&scan, &session_id).is_some();
        sessions.push(ListedSession {
            started_at: capsule_runtime::retention::session_id_timestamp_ms(&session_id)
                .map(fmt_timestamp_ms),
            records_dir: records_dir.display().to_string(),
            session_id,
            context_id,
            running,
        });
    }
    let listing = SessionListing {
        workdir_root: root.display().to_string(),
        records_group: group.display().to_string(),
        sessions,
    };

    if json {
        capsule_runtime::report_println!(
            "{}",
            serde_json::to_string_pretty(&listing)
                .expect("a listing of strings and booleans always serializes")
        );
    } else {
        print_session_listing(&listing);
    }
    Ok(())
}

/// The record in `scan` naming `session_id` whose process is alive, or alive with a start time
/// that could not be read: the one rule by which `mur trace list` reports a session `running` and
/// `mur trace rm` refuses to remove one. Layers 1 and 2 alone, with no door probe.
pub(crate) fn running_record<'a>(
    scan: &'a RecordScan,
    session_id: &str,
) -> Option<&'a RunningRecord> {
    scan.records.iter().find(|record| {
        record.session_id == session_id && running::process_state(record).is_running()
    })
}

/// The table form of `mur trace list`, or the one line an empty group gets.
fn print_session_listing(listing: &SessionListing) {
    if listing.sessions.is_empty() {
        capsule_runtime::report_println!(
            "no sessions in workdir at {} (records in {})",
            listing.workdir_root,
            listing.records_group
        );
        return;
    }
    capsule_runtime::report_println!(
        "{:<LIST_SESSION_WIDTH$}  {:<LIST_STARTED_WIDTH$}  {:<LIST_STATUS_WIDTH$}  CONTEXT",
        "SESSION",
        "STARTED",
        "STATUS"
    );
    for session in &listing.sessions {
        capsule_runtime::report_println!(
            "{:<LIST_SESSION_WIDTH$}  {:<LIST_STARTED_WIDTH$}  {:<LIST_STATUS_WIDTH$}  {}",
            session.session_id,
            session.started_at.as_deref().unwrap_or("-"),
            if session.running { "running" } else { "ended" },
            session.context_id.as_deref().unwrap_or("-")
        );
    }
    capsule_runtime::report_println!("records: {}", listing.records_group);
}

// ── Rm ────────────────────────────────────────────────────────────────────────

/// `mur trace rm --json`: a stable interface. Keys keep their names, types and meanings and
/// serialize in declaration order; a key may be added, never removed or renamed. Each path is what
/// was removed, or `null` when nothing was there. `session_dir` is the work folder the runtime
/// created for a launch without `--workdir`, and always `null` under `--workdir`.
#[derive(Debug, serde::Serialize)]
struct RemovedSession {
    session_id: String,
    records_dir: Option<String>,
    session_dir: Option<String>,
    running_record: Option<String>,
}

/// A directory `mur trace rm` removes: `rel`, one or two segments beneath the directory `base`,
/// which is held by descriptor so that nothing beneath it is resolved by path.
struct Doomed {
    base: WorkdirRoot,
    rel: String,
    place: RefusedPlace,
}

impl Doomed {
    fn path(&self) -> PathBuf {
        self.base.host_path(&self.rel)
    }

    fn remove(&self) -> Result<(), CliError> {
        self.base
            .remove_dir_all(&self.rel)
            .map_err(|error| removal_error(self.base.path(), error, self.place))
    }
}

/// Remove every empty directory under `~/.murmur/records`
/// ([`capsule_runtime::sweep_empty_records_dirs`]) and print [`render_records_sweep`]'s report.
/// Exits `0` whatever was left; `E-IO-004` when `HOME` cannot hold `~/.murmur`, `E-IO-003` when
/// the records root exists and cannot be opened or listed.
pub(crate) fn run_trace_sweep() -> Result<(), CliError> {
    let root = capsule_runtime::records_dir_root().map_err(CliError::from)?;
    let sweep = capsule_runtime::sweep_empty_records_dirs(&root).map_err(|error| {
        CliError::new(
            E_IO_003,
            format!("failed to sweep {}: {error}", root.display()),
        )
    })?;
    for line in render_records_sweep(&sweep) {
        capsule_runtime::report_println!("{line}");
    }
    Ok(())
}

/// `mur trace sweep`'s report: `swept <root>`, a `left` line per directory that could not be
/// removed, sorted by path, and the `removed <n>, left <m>` tally.
fn render_records_sweep(sweep: &capsule_runtime::RecordsSweep) -> Vec<String> {
    let mut lines = vec![format!("swept {}", sweep.root.display())];
    lines.extend(
        sweep
            .left
            .iter()
            .map(|(path, error)| format!("  left     {}: {error}", path.display())),
    );
    lines.push(format!(
        "removed {}, left {}",
        sweep.removed,
        sweep.left.len()
    ));
    lines
}

/// Remove everything `mur` keeps for one ended session of the workdir root `workdir` (default
/// `./workdir`): the work folder the runtime created for it, its records directory, and a running
/// record whose process is gone, in that order, so a partial failure leaves the session listed and
/// removable again.
///
/// `session` is `@N`, a suffix, or a full `ses_` id, which is accepted while either directory is
/// left. A literal path is refused, so a removal is only ever scoped to one root's own sessions.
/// Without `--workdir` the work folder is `./workdir/<id>`, which the runtime created; with it the
/// folder is the operator's and nothing in it is touched, so only the records directory goes —
/// with it the session's `out/`, `home/`, `tmp/` and delegated children's `children/`. Both
/// directories are removed by descriptor and no link is followed; a link or a wrong file type on
/// the way is `E-RUN-050`, and a session whose record names a live process is `E-RUN-024`. Nothing
/// else is touched: not the records group, which `mur trace sweep` removes once empty, not the
/// conversation record. Every failure prints nothing on stdout.
pub(crate) fn run_trace_rm(
    session: String,
    workdir: Option<PathBuf>,
    json: bool,
) -> Result<(), CliError> {
    if session_address::is_literal_path(&session) {
        return Err(CliError::new(
            E_TRC_002,
            format!(
                "'{session}' is not a session address: mur trace rm takes @N, a ses_ id or a \
                 suffix of one"
            ),
        ));
    }
    let created_work_folders = workdir.is_none();
    let root = workdir.unwrap_or_else(|| PathBuf::from("workdir"));
    let group = session_address::records_group(&root)?;
    let root = std::path::absolute(&root).map_err(|e| {
        CliError::new(
            E_IO_003,
            format!("cannot make {} absolute: {e}", root.display()),
        )
    })?;

    let session_id = if session_address::is_full_session_id(&session) {
        session
    } else {
        let query = SessionQuery {
            record_file: "",
            code: E_TRC_002,
            label: None,
        };
        let records_dir = session_address::resolve(Some(&session), &root, &query)?;
        records_dir
            .file_name()
            .expect("an address other than a path resolves to a directory in the group")
            .to_string_lossy()
            .into_owned()
    };
    let session_dir = if created_work_folders {
        directory_beneath(&root, &session_id, RefusedPlace::Workdir)?
    } else {
        None
    };
    let records_dir = directory_beneath(&group, &session_id, RefusedPlace::Records)?;
    if session_dir.is_none() && records_dir.is_none() {
        return Err(CliError::new(
            E_TRC_002,
            format!("session {session_id} not found in {}", group.display()),
        ));
    }

    let scan = running::running_dir_location()
        .and_then(|dir| running::scan(&dir))
        .map_err(|reason| records_unreadable(&reason))?;
    if let Some(record) = running_record(&scan, &session_id) {
        return Err(CliError::with_hint(
            E_RUN_024,
            format!(
                "session {session_id} is still running (pid {}); nothing was removed",
                record.pid
            ),
            format!("stop it with `mur stop {session_id}` first, then remove it"),
        ));
    }
    let stale = scan
        .records
        .iter()
        .find(|record| record.session_id == session_id);

    let mut removed = RemovedSession {
        session_id: session_id.clone(),
        records_dir: None,
        session_dir: None,
        running_record: None,
    };
    if let Some(dir) = &session_dir {
        dir.remove()?;
        removed.session_dir = Some(dir.path().display().to_string());
    }
    if let Some(dir) = &records_dir {
        dir.remove()?;
        removed.records_dir = Some(dir.path().display().to_string());
    }
    if let Some(record) = stale {
        let path =
            running::record_location(&session_id).map_err(|reason| records_unreadable(&reason))?;
        running::prune(record);
        if path.exists() {
            return Err(CliError::new(
                E_IO_003,
                format!("cannot remove the running record {}", path.display()),
            ));
        }
        removed.running_record = Some(path.display().to_string());
    }

    if json {
        capsule_runtime::report_println!(
            "{}",
            serde_json::to_string_pretty(&removed).expect("a record of strings always serializes")
        );
        return Ok(());
    }
    for (what, path) in [
        ("work folder", &removed.session_dir),
        ("records", &removed.records_dir),
        ("running record", &removed.running_record),
    ] {
        if let Some(path) = path {
            capsule_runtime::report_println!("removed {what} {path}");
        }
    }
    Ok(())
}

/// The directory `rel` beneath `base`, reached with no link followed, or `None` when `base` or
/// `rel` is absent. A link or a file that is not a directory anywhere on the way is `E-RUN-050`,
/// so a refusal is never read as absence; `place` is where `base` is, for its hint.
fn directory_beneath(
    base: &Path,
    rel: &str,
    place: RefusedPlace,
) -> Result<Option<Doomed>, CliError> {
    let held = match WorkdirRoot::open(base) {
        Ok(held) => held,
        Err(error) if error.is_not_found() => return Ok(None),
        Err(error) => return Err(removal_error(base, error, place)),
    };
    match held
        .entry_kind(rel)
        .map_err(|error| removal_error(base, error, place))?
    {
        None => Ok(None),
        Some(EntryKind::Directory) => Ok(Some(Doomed {
            base: held,
            rel: rel.to_string(),
            place,
        })),
        Some(EntryKind::Symlink) => Err(refused(
            base,
            rel,
            format!("refused to remove {rel}: {rel} is a symbolic link"),
            place,
        )),
        Some(EntryKind::File | EntryKind::Other) => Err(refused(
            base,
            rel,
            format!("refused to remove {rel}: {rel} is not a directory"),
            place,
        )),
    }
}

/// A [`WorkdirError`] met beneath `base`: a refusal, or a segment that is not a directory, is
/// `E-RUN-050`; any other I/O failure is `E-IO-003`.
fn removal_error(base: &Path, error: WorkdirError, place: RefusedPlace) -> CliError {
    match error {
        WorkdirError::Refused(refusal) => {
            refused(base, &refusal.refused_at, refusal.to_string(), place)
        }
        WorkdirError::Io { path, source } if source.kind() == std::io::ErrorKind::NotADirectory => {
            refused(
                base,
                &path,
                format!("refused to remove beneath {path}: it is not a directory"),
                place,
            )
        }
        error => CliError::new(
            E_IO_003,
            format!("cannot remove beneath {}: {error}", base.display()),
        ),
    }
}

/// `E-RUN-050` for `refused_at`, a path relative to `base`, which is in `place`.
fn refused(base: &Path, refused_at: &str, message: String, place: RefusedPlace) -> CliError {
    CliError::with_hint(
        E_RUN_050,
        format!("{message} (in {})", base.display()),
        path_refused_hint(place, &base.join(refused_at).display().to_string()),
    )
}

// ── mur trace verify ──────────────────────────────────────────────────────────

/// The records directory a resolved session address names: the directory itself, or the one
/// holding the `trace.jsonl` it names.
pub(crate) fn records_dir_of(path: &Path) -> PathBuf {
    if path.is_dir() {
        return path.to_path_buf();
    }
    path.parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// The public key to check against: `--public-key`, or `~/.murmur/keys/record-seal.pub` when it
/// exists. `Ok(None)` when no key was given and the default does not exist, which reads every
/// sealed stream as unverifiable.
pub(crate) fn record_public_key(
    given: Option<&Path>,
) -> Result<Option<capsule_runtime::record_seal::PublicKey>, CliError> {
    use capsule_runtime::record_seal::{public_key_path, PublicKey};
    if let Some(path) = given {
        return PublicKey::load(path).map(Some).map_err(|reason| {
            CliError::new(E_TRC_005, format!("--public-key cannot be used: {reason}"))
        });
    }
    let Ok(home) = capsule_runtime::murmur_home::usable_murmur_home() else {
        return Ok(None);
    };
    Ok(PublicKey::load(&public_key_path(&home)).ok())
}

/// The conversation records root, `~/.murmur/conversations`, of this host.
pub(crate) fn conversations_root() -> Option<PathBuf> {
    capsule_runtime::murmur_home::usable_murmur_home()
        .ok()
        .map(|home| home.join(capsule_runtime::record_seal::CONVERSATIONS_DIR))
}

/// Every stream of the records directory `records_dir`, checked.
pub(crate) fn verify_records(
    records_dir: &Path,
    public_key: Option<&Path>,
) -> Result<capsule_runtime::record_seal::RecordReport, CliError> {
    let key = record_public_key(public_key)?;
    Ok(capsule_runtime::record_seal::verify_session_records(
        records_dir,
        key.as_ref(),
        conversations_root().as_deref(),
    ))
}

/// The worst stream of `report`, the one its verdict comes from.
pub(crate) fn worst_stream(
    report: &capsule_runtime::record_seal::RecordReport,
) -> Option<&capsule_runtime::record_seal::StreamReport> {
    report
        .streams
        .iter()
        .filter(|stream| stream.verdict == report.verdict)
        .find(|stream| stream.verdict != capsule_runtime::record_seal::Verdict::Absent)
}

/// `stream: detail`, naming the first bad line when there is one.
pub(crate) fn stream_finding(stream: &capsule_runtime::record_seal::StreamReport) -> String {
    match stream.first_bad_line {
        Some(line) => format!("{} line {line}: {}", stream.stream, stream.detail),
        None => format!("{}: {}", stream.stream, stream.detail),
    }
}

/// `mur trace show`'s `record:` line: printed for every verdict but `verified`.
fn print_record_mark(trace_path: &Path) {
    use capsule_runtime::record_seal::Verdict;
    let Ok(report) = verify_records(&records_dir_of(trace_path), None) else {
        return;
    };
    if matches!(report.verdict, Verdict::Verified | Verdict::Absent) {
        return;
    }
    let finding = worst_stream(&report)
        .map(stream_finding)
        .unwrap_or_default();
    capsule_runtime::report_println!("record:        {}: {finding}", report.verdict.as_str());
}

/// The code `mur trace verify` exits with for `verdict`, `None` for [`Verdict::Verified`].
///
/// [`Verdict::Verified`]: capsule_runtime::record_seal::Verdict::Verified
pub(crate) fn verdict_code(verdict: capsule_runtime::record_seal::Verdict) -> Option<&'static str> {
    use capsule_runtime::record_seal::Verdict;
    match verdict {
        Verdict::Verified => None,
        Verdict::Changed => Some(E_TRC_003),
        Verdict::Unsealed => Some(E_TRC_004),
        Verdict::Unverifiable => Some(E_TRC_005),
        Verdict::Absent => Some(E_TRC_001),
    }
}

/// `mur trace verify`: a session's records, or with `bundle` an exported bundle.
pub(crate) fn run_trace_verify(
    session: Option<String>,
    workdir_arg: Option<PathBuf>,
    bundle: Option<PathBuf>,
    public_key: Option<PathBuf>,
    json: bool,
) -> Result<(), CliError> {
    use capsule_runtime::record_seal::Verdict;
    if let Some(bundle) = bundle {
        return super::trace_export::run_trace_verify_bundle(bundle, public_key, json);
    }
    let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let workdir = workdir_arg.unwrap_or_else(|| current_dir.join("workdir"));
    let path = resolve_session(session, &workdir)?;
    let records_dir = records_dir_of(&path);
    let report = verify_records(&records_dir, public_key.as_deref())?;
    let attachments = trace_attach::attachment_entries(&records_dir, &report);
    if json {
        let output = trace_attach::VerifyOutput {
            report: &report,
            attachments: &attachments,
            bundle: None,
        };
        capsule_runtime::report_println!(
            "{}",
            serde_json::to_string_pretty(&output).unwrap_or_else(|_| "{}".to_string())
        );
    } else {
        print_record_report(&report);
        trace_attach::print_attachments(&attachments);
    }
    let session_name = report
        .session_id
        .clone()
        .unwrap_or_else(|| records_dir.display().to_string());
    let finding = worst_stream(&report)
        .map(stream_finding)
        .unwrap_or_default();
    match report.verdict {
        Verdict::Verified => Ok(()),
        Verdict::Changed => Err(CliError::new(
            E_TRC_003,
            format!("the record of session {session_name} has changed: {finding}"),
        )),
        Verdict::Unsealed => Err(CliError::new(
            E_TRC_004,
            format!("the record of session {session_name} is not sealed: {finding}"),
        )),
        Verdict::Unverifiable => Err(CliError::new(
            E_TRC_005,
            format!("the record of session {session_name} cannot be verified: {finding}"),
        )),
        Verdict::Absent => Err(CliError::new(
            E_TRC_001,
            format!("{} holds no trace.jsonl to verify", records_dir.display()),
        )),
    }
}

/// One row per stream, then the `record:` line naming the key used.
pub(crate) fn print_record_report(report: &capsule_runtime::record_seal::RecordReport) {
    let width = report
        .streams
        .iter()
        .map(|stream| stream.stream.len())
        .max()
        .unwrap_or(6)
        .max(6);
    capsule_runtime::report_println!(
        "{:<width$}  {:<12}  {:>6}  detail",
        "stream",
        "verdict",
        "lines"
    );
    for stream in &report.streams {
        let lines = if stream.verdict == capsule_runtime::record_seal::Verdict::Absent {
            "-".to_string()
        } else {
            stream.lines.to_string()
        };
        capsule_runtime::report_println!(
            "{:<width$}  {:<12}  {:>6}  {}",
            stream.stream,
            stream.verdict.as_str(),
            lines,
            stream.detail
        );
        for note in &stream.notes {
            capsule_runtime::report_println!("{:<width$}  note: {note}", "");
        }
    }
    let key = match (&report.public_key.key_id, &report.public_key.path) {
        (Some(id), Some(path)) => format!("key {id} ({path})"),
        (Some(id), None) => format!("key {id}"),
        _ => "no public key".to_string(),
    };
    capsule_runtime::report_println!("record: {}, checked with {key}", report.verdict.as_str());
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `trace.jsonl`'s `shell` record gained a `binary` key (the invoked program's
    /// resolved path) alongside the existing `command`. [`ShellEvent`] declares neither
    /// and carries no `deny_unknown_fields`, so `mur trace show` keeps parsing the new
    /// records unchanged — this pins that tolerance so a later `deny_unknown_fields`
    /// cannot silently break reading every trace the runtime now writes.
    #[test]
    fn shell_record_with_binary_key_still_parses() {
        let line = r#"{"event_type":"shell","session_id":"s","timestamp":1,"turn":2,"binary":"/usr/bin/pytest","command":"-q tests/","exit_code":0,"stdout_bytes":7,"stderr_bytes":0,"duration_ms":12}"#;

        let parsed = serde_json::from_str::<TraceEvent>(line).expect("unknown keys are ignored");
        match parsed {
            TraceEvent::Shell(e) => {
                assert_eq!(e.exit_code, 0);
                assert_eq!(e.duration_ms, 12);
            }
            other => panic!("expected a shell event, got {other:?}"),
        }
    }

    /// `compaction` carries `tokens_before_source` and `compaction_declined` carries
    /// `tokens_source`. Neither event struct declares them, so `mur trace show` reads both
    /// unchanged.
    #[test]
    fn compaction_records_with_a_token_source_still_parse() {
        let compaction = r#"{"event_type":"compaction","session_id":"s","timestamp":1,"turn":3,"tokens_before":620,"tokens_before_source":"actual","tokens_after":180}"#;
        match serde_json::from_str::<TraceEvent>(compaction).expect("unknown keys are ignored") {
            TraceEvent::Compaction(e) => {
                assert_eq!((e.turn, e.tokens_before, e.tokens_after), (3, 620, 180))
            }
            other => panic!("expected a compaction event, got {other:?}"),
        }
        let declined = r#"{"event_type":"compaction_declined","session_id":"s","timestamp":1,"turn":2,"tokens":4321,"tokens_source":"estimate","reason":"no_hook_replacement"}"#;
        match serde_json::from_str::<TraceEvent>(declined).expect("unknown keys are ignored") {
            TraceEvent::CompactionDeclined(e) => assert_eq!(e.tokens, 4321),
            other => panic!("expected a compaction_declined event, got {other:?}"),
        }
    }

    /// An `inference` line for the Call settings tests: `origin` and `settings` are spliced in
    /// verbatim, so `settings` is `""` for a line that names none.
    fn call_settings_line(
        turn: u32,
        origin: Option<&str>,
        decision: &str,
        settings: &str,
    ) -> String {
        let origin = origin.map_or(String::new(), |o| format!(r#","origin":"{o}""#));
        let failure = if decision == "error" {
            r#","stop_reason":"error","error_code":"driver_error","error":"HTTP 500: boom""#
        } else {
            ""
        };
        format!(
            r#"{{"event_type":"inference","session_id":"ses_child","timestamp":1791000002000,"turn":{turn},"input_tokens":10,"output_tokens":5,"decision":"{decision}","tool_name":null{origin}{failure}{settings}}}"#
        )
    }

    fn call_settings_of(lines: &[String]) -> Vec<String> {
        let mut trace = format!("{UNENDED_START}\n");
        for line in lines {
            trace.push_str(line);
            trace.push('\n');
        }
        let (_dir, path) = trace_of(&trace);
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        call_settings_rows(&metrics.inference_records)
    }

    const TURN_SETTINGS: &str =
        r#","max_output_tokens":4096,"driver_config":{"reasoning_effort":"high"}"#;
    const COMPACTION_SETTINGS: &str =
        r#","max_output_tokens":2000,"driver_config":{"reasoning_effort":"low"}"#;

    /// One row per distinct caller, cap and config, in order of first appearance, each counting
    /// its calls and listing its distinct turns.
    #[test]
    fn call_settings_rows_group_by_caller_cap_and_config_in_first_seen_order() {
        let rows = call_settings_of(&[
            call_settings_line(0, None, "end_turn", TURN_SETTINGS),
            call_settings_line(0, Some("hook:compactor"), "end_turn", COMPACTION_SETTINGS),
            call_settings_line(1, None, "end_turn", TURN_SETTINGS),
            call_settings_line(
                2,
                None,
                "end_turn",
                r#","max_output_tokens":1234,"driver_config":{"reasoning_effort":"high"}"#,
            ),
            call_settings_line(3, None, "end_turn", TURN_SETTINGS),
        ]);
        assert_eq!(
            rows,
            [
                r#"agent  max_tokens 4096  driver_config {"reasoning_effort":"high"}  3 calls  turns 0, 1, 3"#,
                r#"hook:compactor  max_tokens 2000  driver_config {"reasoning_effort":"low"}  1 call  turn 0"#,
                r#"agent  max_tokens 1234  driver_config {"reasoning_effort":"high"}  1 call  turn 2"#,
            ]
        );
    }

    /// Two calls on one turn are two calls and one turn; a `null` config reads `none`, and a
    /// config differing only in its value is a group of its own.
    #[test]
    fn call_settings_rows_count_calls_apart_from_turns_and_show_a_null_config_as_none() {
        let rows = call_settings_of(&[
            call_settings_line(
                0,
                Some("hook:compactor"),
                "end_turn",
                r#","max_output_tokens":2000,"driver_config":null"#,
            ),
            call_settings_line(
                0,
                Some("hook:compactor"),
                "end_turn",
                r#","max_output_tokens":2000,"driver_config":null"#,
            ),
            call_settings_line(1, Some("hook:compactor"), "end_turn", COMPACTION_SETTINGS),
        ]);
        assert_eq!(
            rows,
            [
                "hook:compactor  max_tokens 2000  driver_config none  2 calls  turn 0",
                r#"hook:compactor  max_tokens 2000  driver_config {"reasoning_effort":"low"}  1 call  turn 1"#,
            ]
        );
    }

    /// A failed call is one of its group's calls.
    #[test]
    fn call_settings_rows_count_a_failed_call() {
        let rows = call_settings_of(&[
            call_settings_line(0, None, "end_turn", TURN_SETTINGS),
            call_settings_line(1, None, "error", TURN_SETTINGS),
        ]);
        assert_eq!(
            rows,
            [
                r#"agent  max_tokens 4096  driver_config {"reasoning_effort":"high"}  2 calls  turns 0, 1"#
            ]
        );
    }

    /// With no line naming its settings — a `transport: process` session, or an older runtime's
    /// trace — there are no rows and so no section.
    #[test]
    fn call_settings_rows_are_empty_when_no_line_names_its_settings() {
        let rows = call_settings_of(&[
            call_settings_line(0, None, "end_turn", ""),
            call_settings_line(1, None, "end_turn", ""),
        ]);
        assert!(rows.is_empty(), "{rows:?}");
    }

    const UNENDED_START: &str = r#"{"event_type":"session_start","session_id":"ses_child","timestamp":1791000000000,"capsule_name":"worker","capsule_version":"0.1.0","model":"m","max_turns":5}"#;
    const UNENDED_TASK: &str = r#"{"event_type":"task_start","event_id":"evt_1","session_id":"ses_child","timestamp":1791000001000,"task_id":"tsk_1","context_id":"ctx_1","source":"a2a","message_parts_bytes":9}"#;
    const UNENDED_TURN: &str = r#"{"event_type":"inference","event_id":"evt_2","session_id":"ses_child","timestamp":1791000004500,"turn":0,"task_id":"tsk_1","input_tokens":10,"output_tokens":5,"decision":"end_turn","stop_reason":"end_turn","tool_name":null}"#;

    fn trace_of(lines: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("trace.jsonl");
        std::fs::write(&path, lines).unwrap();
        (dir, path)
    }

    /// A light record's top-level `unconfined` stands in for `effective_grants.unconfined`, and
    /// only a light record carries the digest `mur trace show` prints on its `records:` line.
    #[test]
    fn trace_show_reads_a_light_records_digest_and_unconfined_mirror() {
        let sha = "ab".repeat(32);
        let start = |extra: &str| {
            format!(
                r#"{{"event_type":"session_start","session_id":"ses_child","timestamp":1791000000000,"capsule_name":"worker","capsule_version":"0.1.0","model":"m","max_turns":5{extra}}}"#
            )
        };
        let light_unconfined = start(&format!(
            r#","effective_grants_sha256":"{sha}","unconfined":{{"user":"dev","uid":1000,"home":"/home/dev"}},"trace_records":"light""#
        ));
        let (_dir, path) = trace_of(&format!("{light_unconfined}\n{UNENDED_TURN}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(metrics.light_grants_sha256.as_deref(), Some(sha.as_str()));
        assert_eq!(
            metrics.unconfined,
            Some(TraceUnconfined {
                user: Some("dev".to_string()),
                home: Some("/home/dev".to_string()),
            })
        );

        let light_contained = start(&format!(
            r#","effective_grants_sha256":"{sha}","trace_records":"light""#
        ));
        let (_dir, path) = trace_of(&format!("{light_contained}\n{UNENDED_TURN}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(metrics.light_grants_sha256.as_deref(), Some(sha.as_str()));
        assert_eq!(metrics.unconfined, None);

        let full = start(r#","effective_grants":{"unconfined":null}"#);
        let (_dir, path) = trace_of(&format!("{full}\n{UNENDED_TURN}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(metrics.light_grants_sha256, None);
        assert_eq!(metrics.unconfined, None);
    }

    /// An on_failure record keeps the whole grant set and says which level wrote it; neither a
    /// full nor a light record reads as one.
    #[test]
    fn trace_show_reads_an_on_failure_record() {
        let start = |extra: &str| {
            format!(
                r#"{{"event_type":"session_start","session_id":"ses_child","timestamp":1791000000000,"capsule_name":"worker","capsule_version":"0.1.0","model":"m","max_turns":5{extra}}}"#
            )
        };
        let on_failure = start(
            r#","effective_grants":{"unconfined":{"user":"dev","uid":1000,"home":"/home/dev"}},"trace_records":"on_failure""#,
        );
        let (_dir, path) = trace_of(&format!("{on_failure}\n{UNENDED_TURN}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert!(metrics.records_on_failure);
        assert_eq!(metrics.light_grants_sha256, None);
        assert_eq!(
            metrics.unconfined,
            Some(TraceUnconfined {
                user: Some("dev".to_string()),
                home: Some("/home/dev".to_string()),
            })
        );

        let sha = "ab".repeat(32);
        for other in [
            start(r#","effective_grants":{"unconfined":null}"#),
            start(&format!(
                r#","effective_grants_sha256":"{sha}","trace_records":"light""#
            )),
        ] {
            let (_dir, path) = trace_of(&format!("{other}\n{UNENDED_TURN}\n"));
            let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
            assert!(!metrics.records_on_failure, "{other}");
        }
    }

    /// A trimmed block shows as `trimmed, omitted: <names>`; a standard block, a `null` one and a
    /// trace written before the key show nothing.
    #[test]
    fn trace_show_names_the_parts_a_trimmed_capsule_block_omitted() {
        let start = |extra: &str| {
            format!(
                r#"{{"event_type":"session_start","session_id":"ses_child","timestamp":1791000000000,"capsule_name":"worker","capsule_version":"0.1.0","model":"m","max_turns":5{extra}}}"#
            )
        };
        let trimmed = start(
            r#","capsule_block":{"standard":false,"received":["limits"],"omitted":["name","version","murmur_md_notice"]}"#,
        );
        let (_dir, path) = trace_of(&format!("{trimmed}\n{UNENDED_TURN}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(
            metrics.capsule_trimmed.as_deref(),
            Some("trimmed, omitted: name, version, murmur_md_notice")
        );
        for other in [
            start(
                r#","capsule_block":{"standard":true,"received":["name","version"],"omitted":[]}"#,
            ),
            start(r#","capsule_block":null"#),
            start(""),
        ] {
            let (_dir, path) = trace_of(&format!("{other}\n{UNENDED_TURN}\n"));
            let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
            assert_eq!(metrics.capsule_trimmed, None, "{other}");
        }
    }

    /// `spend_tokens` of a trace holding `UNENDED_START` and then `lines`.
    fn spend_of(lines: &[&str]) -> u64 {
        let mut trace = format!("{UNENDED_START}\n");
        for line in lines {
            trace.push_str(line);
            trace.push('\n');
        }
        let (_dir, path) = trace_of(&trace);
        eval_trace_summary(&path)
            .expect("the trace reads")
            .spend_tokens
    }

    /// Each line is charged as the spend meter charged its call: the provider's request and
    /// output when both counts are on the line, the runtime's counts otherwise, a retry's
    /// `charged_tokens` as written, and thinking never.
    #[test]
    fn spend_reads_each_call_as_the_meter_charged_it() {
        let provider = r#"{"event_type":"inference","turn":0,"input_tokens":90,"output_tokens":4,"input_tokens_actual":100,"output_tokens_actual":5,"cached_tokens":25,"cache_write_tokens":7,"thinking_tokens":300,"decision":"end_turn","tool_name":null}"#;
        assert_eq!(spend_of(&[provider]), 100 + 25 + 7 + 5);

        // An input count alone is no report: the runtime's own counts are charged.
        let runtime = r#"{"event_type":"inference","turn":0,"input_tokens":90,"output_tokens":4,"input_tokens_actual":100,"cached_tokens":25,"thinking_tokens":300,"decision":"end_turn","tool_name":null}"#;
        assert_eq!(spend_of(&[runtime]), 94);

        let process = r#"{"event_type":"inference","turn":0,"transport":"process","input_tokens":40,"output_tokens":20,"cached_tokens":1000,"decision":"end_turn","tool_name":null}"#;
        assert_eq!(spend_of(&[process]), 60);

        let failed = r#"{"event_type":"inference","turn":1,"decision":"error","stop_reason":"error","error_code":"driver_error","error":"HTTP 500: boom","tool_name":null}"#;
        assert_eq!(spend_of(&[failed]), 0);

        let retry = r#"{"event_type":"inference_retry","turn":0,"attempt":1,"max_retries":6,"reason":"driver","error":"stream broke","delay_ms":8,"charged_tokens":120}"#;
        let released = r#"{"event_type":"inference_retry","turn":0,"attempt":2,"max_retries":6,"reason":"status","provider_status":429,"error":"HTTP 429","delay_ms":8,"charged_tokens":0}"#;
        assert_eq!(spend_of(&[retry]), 120);
        assert_eq!(
            spend_of(&[retry, released, provider, runtime, process, failed]),
            120 + 137 + 94 + 60
        );
    }

    /// The harness section shows the latest window per name, in the order names were first
    /// reported, after the other harness lines; a member the harness did not report is left out.
    #[test]
    fn harness_quota_shows_the_latest_window_per_name() {
        let first = r#"{"event_type":"harness_quota","event_id":"evt_3","session_id":"ses_child","timestamp":1791000002000,"task_id":"tsk_1","windows":[{"name":"five-hour","used":0.25,"resets_at_ms":1792497600999,"window_minutes":300,"state":"ok"},{"name":"seven-day","used":0.1}]}"#;
        let warning = r#"{"event_type":"harness_warning","event_id":"evt_4","session_id":"ses_child","timestamp":1791000002500,"code":"W-SEC-031","message":"not a subscription"}"#;
        let second = r#"{"event_type":"harness_quota","event_id":"evt_5","session_id":"ses_child","timestamp":1791000003000,"task_id":"tsk_1","windows":[{"name":"five-hour","used":0.97,"state":"warning"},{"name":"extra"}]}"#;
        let (_dir, path) = trace_of(&format!(
            "{UNENDED_START}\n{UNENDED_TASK}\n{first}\n{warning}\n{second}\n{UNENDED_TURN}\n"
        ));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        let lines: Vec<&str> = metrics.harness_lines.iter().map(|l| l.0.as_str()).collect();
        assert_eq!(
            lines,
            [
                "warning W-SEC-031: not a subscription",
                "quota five-hour: used 0.97, warning",
                "quota seven-day: used 0.1",
                "quota extra: no members reported",
            ]
        );
        let (_dir, path) = trace_of(&format!("{UNENDED_START}\n{UNENDED_TASK}\n{first}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(
            metrics.harness_lines[0].0,
            "quota five-hour: used 0.25, resets 2026-10-20T12:00:00Z, 300 min window, ok"
        );
    }

    /// A trace with no `harness_quota` record prints no quota line.
    #[test]
    fn harness_quota_absent_prints_no_quota_line() {
        let (_dir, path) = trace_of(&format!(
            "{UNENDED_START}\n{UNENDED_TASK}\n{UNENDED_TURN}\n"
        ));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert!(metrics.harness_lines.is_empty());
    }

    /// A session killed before it wrote `session_end` is read from the lines it left: its status
    /// names the last event, its duration spans the lines, and its totals are their own count.
    #[test]
    fn a_trace_with_no_session_end_shows_how_far_it_got() {
        let (_dir, path) = trace_of(&format!(
            "{UNENDED_START}\n{UNENDED_TASK}\n{UNENDED_TURN}\n"
        ));
        let (metrics, _) = load_metrics_for_show(&path).expect("an unended trace still shows");
        assert_eq!(
            metrics.exit_status,
            "ended without a session_end (last event: inference at 2026-10-03T04:00:04.500Z)"
        );
        assert!(!metrics.ending_recorded);
        assert_eq!(metrics.duration_ms, 4500);
        assert_eq!(metrics.total_turns, 1);
        assert_eq!(
            (metrics.total_input_tokens, metrics.total_output_tokens),
            (10, 5)
        );

        // Every command that compares totals refuses it.
        let refused = load_metrics(&path)
            .err()
            .expect("load_metrics refuses an unended trace");
        assert_eq!(refused.code, E_TRC_001);
        assert!(
            refused.message.contains("no session_end event found"),
            "{}",
            refused.message
        );
    }

    /// A final line a killed writer left half-written is skipped and named; one anywhere else is
    /// refused, and so is a trace with no `session_start`.
    #[test]
    fn a_torn_final_line_is_skipped_and_named_and_any_other_is_refused() {
        let torn = r#"{"event_type":"task_end","session_"#;
        let (_dir, path) = trace_of(&format!("{UNENDED_START}\n{UNENDED_TASK}\n{torn}"));
        let (metrics, _) = load_metrics_for_show(&path).expect("a torn tail still shows");
        assert_eq!(
            metrics.exit_status,
            "ended without a session_end (last event: task_start at 2026-10-03T04:00:01.000Z; \
             line 3, the last, is not valid JSON and was skipped)"
        );

        let (_dir, path) = trace_of(&format!("{UNENDED_START}\n{torn}\n{UNENDED_TASK}\n"));
        let refused = load_metrics_for_show(&path)
            .err()
            .expect("a torn middle line is refused");
        assert_eq!(refused.code, E_TRC_001);
        assert!(refused.message.contains(":2:"), "{}", refused.message);

        let (_dir, path) = trace_of(&format!("{UNENDED_TASK}\n{UNENDED_TURN}\n"));
        let refused = load_metrics_for_show(&path)
            .err()
            .expect("no session_start is refused");
        assert!(
            refused.message.contains("no session_start event found"),
            "{}",
            refused.message
        );
    }

    fn task_row(line: &str) -> String {
        let record = TraceRecord {
            identity: serde_json::from_str::<EventIdentity>(line).unwrap_or_default(),
            event: serde_json::from_str::<TraceEvent>(line).expect("task_start should parse"),
        };
        steps_row(&record, false).expect("a task_start renders a row")
    }

    #[test]
    fn task_row_names_the_origin_and_trust_class() {
        let line = r#"{"event_type":"task_start","event_id":"evt_1","session_id":"s","timestamp":1,"task_id":"tsk_0a1b2c3d4e5f","context_id":"ctx_3c4d5e6f7a8b","source":"a2a","origin":"peer","trust":"untrusted","message_parts_bytes":9}"#;
        assert_eq!(
            task_row(line),
            "task tsk_0a1b2c3d…  ctx_3c4d5e6f…  (a2a, peer/untrusted)"
        );
    }

    #[test]
    fn task_row_names_the_lane_the_task_waited_in() {
        let line = r#"{"event_type":"task_start","event_id":"evt_1","session_id":"s","timestamp":1,"task_id":"tsk_0a1b2c3d4e5f","context_id":"ctx_3c4d5e6f7a8b","source":"a2a","origin":"peer","trust":"trusted","lane":"peer","message_parts_bytes":9}"#;
        assert_eq!(
            task_row(line),
            "task tsk_0a1b2c3d…  ctx_3c4d5e6f…  (a2a, peer/trusted, lane peer)"
        );
    }

    /// A trace written before `origin` and `trust` existed renders its task row without them,
    /// rather than inventing a class it has no record of.
    #[test]
    fn task_row_omits_provenance_a_trace_predates() {
        let line = r#"{"event_type":"task_start","event_id":"evt_1","session_id":"s","timestamp":1,"task_id":"tsk_0a1b2c3d4e5f","context_id":"ctx_3c4d5e6f7a8b","source":"task_md","message_parts_bytes":9}"#;
        assert_eq!(
            task_row(line),
            "task tsk_0a1b2c3d…  ctx_3c4d5e6f…  (task_md)"
        );
        let session_dir = tempfile::tempdir().unwrap();
        std::fs::write(session_dir.path().join("trace.jsonl"), format!("{line}\n")).unwrap();
        assert_eq!(
            trace_head(session_dir.path()).unwrap().context_id,
            Some("ctx_3c4d5e6f7a8b".to_string()),
            "an older trace must still resolve its context id for `mur run --resume`"
        );
    }

    /// One row for any record `steps_row` renders, so the detached-shell rows below are pinned
    /// exactly as the task rows above are.
    fn row(line: &str) -> String {
        let record = TraceRecord {
            identity: serde_json::from_str::<EventIdentity>(line).unwrap_or_default(),
            event: serde_json::from_str::<TraceEvent>(line).expect("the record should parse"),
        };
        steps_row(&record, false).expect("the record renders a row")
    }

    const FAILED_REJECTION: &str = r#"{"event_type":"inference","event_id":"evt_2","session_id":"s","timestamp":1,"turn":0,"task_id":"tsk_1","decision":"error","stop_reason":"error","tool_name":null,"error_code":"credential_rejected","error":"the provider rejected the inference credential credentials.KEY in /h/config.yaml (HTTP 401)","provider_status":401}"#;
    const FAILED_TRAP: &str = r#"{"event_type":"inference","event_id":"evt_3","session_id":"s","timestamp":1,"turn":1,"task_id":"tsk_1","decision":"error","stop_reason":"error","tool_name":null,"error_code":"driver_failed","error":"driver invocation failed: wasm trap: unreachable"}"#;
    const FAILED_HOOK: &str = r#"{"event_type":"inference","event_id":"evt_4","session_id":"s","timestamp":1,"turn":2,"task_id":"tsk_1","input_tokens":40,"decision":"error","stop_reason":"error","tool_name":null,"origin":"hook:compactor","model":"m","error_code":"driver_error","error":"inference driver returned an error: HTTP 500: boom","provider_status":500}"#;
    const ANSWERED_TURN: &str = r#"{"event_type":"inference","event_id":"evt_5","session_id":"s","timestamp":1,"turn":0,"task_id":"tsk_1","input_tokens":10,"output_tokens":5,"decision":"end_turn","stop_reason":"end_turn","tool_name":null}"#;

    fn inference_event(line: &str) -> InferenceEvent {
        match serde_json::from_str::<TraceEvent>(line).unwrap() {
            TraceEvent::Inference(e) => e,
            other => panic!("expected an inference event, got {other:?}"),
        }
    }

    #[test]
    fn the_turns_section_lists_each_failed_call_in_trace_order() {
        let records: Vec<InferenceRecord> =
            [ANSWERED_TURN, FAILED_REJECTION, FAILED_TRAP, FAILED_HOOK]
                .into_iter()
                .map(|line| InferenceRecord::from_event(inference_event(line)))
                .collect();
        assert_eq!(
            failed_call_lines(&records),
            [
                "failed:     turn 0  credential_rejected  HTTP 401",
                "            the provider rejected the inference credential credentials.KEY in /h/config.yaml (HTTP 401)",
                "failed:     turn 1  driver_failed",
                "            driver invocation failed: wasm trap: unreachable",
                "failed:     turn 2  hook:compactor  driver_error  HTTP 500",
                "            inference driver returned an error: HTTP 500: boom",
            ]
        );
    }

    #[test]
    fn a_long_failed_call_error_is_cut_to_two_hundred_characters() {
        let line = FAILED_TRAP.replace(
            "driver invocation failed: wasm trap: unreachable",
            &"é".repeat(250),
        );
        let lines = failed_call_lines(&[InferenceRecord::from_event(inference_event(&line))]);
        assert_eq!(lines[1], format!("            {}…", "é".repeat(200)));
    }

    #[test]
    fn a_failed_call_renders_its_code_and_status_on_its_steps_row() {
        assert_eq!(
            row(FAILED_REJECTION),
            "turn 0  error  credential_rejected  HTTP 401"
        );
        assert_eq!(row(FAILED_TRAP), "turn 1  error  driver_failed");
        assert!(
            row(FAILED_HOOK).ends_with("hook:compactor  error  driver_error  HTTP 500"),
            "{}",
            row(FAILED_HOOK)
        );
        assert_eq!(row(ANSWERED_TURN), "turn 0  end_turn");
    }

    #[test]
    fn a_failed_agent_loop_call_is_neither_a_steps_turn_nor_a_wire_turn() {
        assert!(!inference_event(FAILED_REJECTION).is_steps_turn());
        assert!(!inference_event(FAILED_HOOK).is_steps_turn());
        assert!(inference_event(ANSWERED_TURN).is_steps_turn());

        let records = [FAILED_REJECTION, FAILED_TRAP]
            .into_iter()
            .map(|line| TraceRecord {
                identity: EventIdentity::default(),
                event: serde_json::from_str::<TraceEvent>(line).unwrap(),
            })
            .collect();
        let index = WireIndex::build(records);
        assert!(
            index.turns_numbered(0).is_empty(),
            "--turn 0 does not offer a failed call"
        );
        assert!(index.turns.is_empty());
    }

    #[test]
    fn shell_detached_row_names_the_work_id_and_the_grace_it_outran() {
        let line = r#"{"event_type":"shell_detached","event_id":"evt_1","session_id":"s","timestamp":1,"turn":2,"task_id":"tsk_1","work_id":"wrk_0a1b2c3d4e5f6a7b","binary":"/usr/bin/bash","command":"make -j8","grace_ms":10000}"#;
        assert_eq!(
            row(line),
            "shell_detached /usr/bin/bash  wrk_0a1b2c3d…  detached after 10.0s"
        );
    }

    /// A session with no grace demotes only on an abandoned call or a cancel, and its line
    /// carries no `grace_ms`.
    #[test]
    fn shell_detached_row_with_no_grace_says_detached_and_no_duration() {
        let line = r#"{"event_type":"shell_detached","event_id":"evt_1","session_id":"s","timestamp":1,"turn":2,"task_id":"tsk_1","work_id":"wrk_0a1b2c3d4e5f6a7b","binary":"/usr/bin/bash","command":"make -j8"}"#;
        assert_eq!(
            row(line),
            "shell_detached /usr/bin/bash  wrk_0a1b2c3d…  detached"
        );
    }

    #[test]
    fn shell_completed_row_names_the_work_id_the_exit_code_and_the_output_path() {
        let line = r#"{"event_type":"shell_completed","event_id":"evt_2","session_id":"s","timestamp":2,"work_id":"wrk_0a1b2c3d4e5f6a7b","binary":"/usr/bin/bash","command":"make -j8","exit_code":0,"duration_ms":42000,"output_path":"/home/test/.murmur/records/work/s/logs/wrk_0a1b2c3d4e5f6a7b.log","output_bytes":900,"status":"ok","completion_task_id":"tsk_2"}"#;
        assert_eq!(
            row(line),
            "shell_completed /usr/bin/bash  wrk_0a1b2c3d…  exit 0 ✓  42.0s  /home/test/.murmur/records/work/s/logs/wrk_0a1b2c3d4e5f6a7b.log"
        );
    }

    const STALLED_NOTED: &str = r#"{"event_type":"shell_stalled","event_id":"evt_7","parent_id":"evt_1","session_id":"s","timestamp":7,"action":"noted","task_id":"tsk_1","binary":"/usr/bin/bash","command":"sleep 6","pid":4099,"age_ms":2400,"quiet_ms":2000,"cpu_ms":0,"output_bytes":0,"stall_secs":2,"processes":[{"pid":4099,"ppid":4000,"name":"tokio-rt-worker","state":"sleeping","wait":null,"note":"Murmur's own process, which runs the command inside the session's PID namespace; its wait is not shown"},{"pid":4100,"ppid":4099,"name":"bash","state":"sleeping","wait":"do_wait"},{"pid":4101,"ppid":4100,"name":"sleep","state":"sleeping","wait":null},{"pid":4102,"ppid":4100,"name":"spin","state":"running","wait":null}],"wait_unavailable":"the host did not expose /proc/<pid>/wchan to mur for pid 4101, so what those processes wait on is not known"}"#;

    #[test]
    fn shell_stalled_steps_row_names_the_action_age_cpu_and_each_process() {
        assert_eq!(
            row(STALLED_NOTED),
            "shell_stalled noted  /usr/bin/bash  pid 4099  age 2.4s  quiet 2.0s  cpu 0ms  output 0 B  \
             tokio-rt-worker (4099) sleeping, mur's own process, wait not shown, \
             bash (4100) sleeping do_wait, sleep (4101) sleeping wait unavailable, spin (4102) running"
        );
        let resumed = r#"{"event_type":"shell_stalled","event_id":"evt_8","parent_id":"evt_1","session_id":"s","timestamp":8,"action":"resumed","task_id":null,"work_id":"wrk_0a1b2c3d4e5f6a7b","binary":"/usr/bin/bash","command":"sleep 6","pid":4100,"age_ms":4100,"quiet_ms":3600,"cpu_ms":10,"output_bytes":5,"stall_secs":2}"#;
        assert_eq!(
            row(resumed),
            "shell_stalled resumed  /usr/bin/bash  wrk_0a1b2c3d…  pid 4100  age 4.1s  quiet 3.6s  cpu 10ms  output 5 B"
        );
    }

    #[test]
    fn shell_stalled_show_rows_list_each_process_and_why_a_wait_is_unknown() {
        let event: ShellStalledEvent = match serde_json::from_str(STALLED_NOTED).unwrap() {
            TraceEvent::ShellStalled(event) => event,
            other => panic!("parsed as {other:?}"),
        };
        assert_eq!(
            event.show_rows(),
            [
                "noted  /usr/bin/bash  pid 4099  age 2.4s  quiet 2.0s  cpu 0ms  output 0 B",
                "  tokio-rt-worker (4099) sleeping, mur's own process, wait not shown",
                "  bash (4100) sleeping do_wait",
                "  sleep (4101) sleeping wait unavailable",
                "  spin (4102) running",
                "  wait unavailable: the host did not expose /proc/<pid>/wchan to mur for pid 4101, so what those processes wait on is not known",
            ]
        );
        let capped = STALLED_NOTED.replace(
            r#""stall_secs":2"#,
            r#""stall_secs":2,"processes_omitted":9"#,
        );
        let event: ShellStalledEvent = match serde_json::from_str(&capped).unwrap() {
            TraceEvent::ShellStalled(event) => event,
            other => panic!("parsed as {other:?}"),
        };
        assert_eq!(event.show_rows()[5], "  9 more");
    }

    #[test]
    fn shell_stalled_records_and_stall_stops_reach_trace_show() {
        let session_dir = tempfile::tempdir().unwrap();
        let shell = r#"{"event_type":"shell","event_id":"evt_6","session_id":"s","timestamp":6,"turn":1,"task_id":"tsk_1","binary":"/usr/bin/bash","command":"sleep 30","exit_code":137,"stdout_bytes":0,"stderr_bytes":0,"duration_ms":3100,"stopped":"stalled"}"#;
        let end = r#"{"event_type":"session_end","session_id":"ses_child","timestamp":1791000005000,"total_turns":1,"total_input_tokens":1,"total_output_tokens":1,"total_tool_calls":1,"total_shell_calls":1,"duration_ms":5000,"exit_status":"ok"}"#;
        std::fs::write(
            session_dir.path().join("trace.jsonl"),
            format!("{UNENDED_START}\n{STALLED_NOTED}\n{shell}\n{end}\n"),
        )
        .unwrap();
        let (metrics, _) = load_metrics(&session_dir.path().join("trace.jsonl")).unwrap();
        assert_eq!(metrics.stalled_rows.len(), 1);
        assert_eq!(
            metrics.stalled_rows[0][1],
            "  tokio-rt-worker (4099) sleeping, mur's own process, wait not shown"
        );
        assert_eq!(metrics.stalled_rows[0][2], "  bash (4100) sleeping do_wait");
        assert_eq!(metrics.stalled_stops, 1);
    }

    #[test]
    fn shell_stalled_stop_shows_beside_the_exit_and_old_shell_rows_are_unchanged() {
        let stopped = r#"{"event_type":"shell","event_id":"evt_6","session_id":"s","timestamp":6,"turn":1,"task_id":"tsk_1","binary":"/usr/bin/bash","command":"sleep 30","exit_code":137,"stdout_bytes":0,"stderr_bytes":0,"duration_ms":3100,"stopped":"stalled"}"#;
        assert_eq!(
            row(stopped),
            "shell      /usr/bin/bash  exit 137  stopped: stalled  3.1s"
        );
        let old = r#"{"event_type":"shell","event_id":"evt_6","session_id":"s","timestamp":6,"turn":1,"task_id":"tsk_1","binary":"/usr/bin/bash","command":"echo hi","exit_code":0,"stdout_bytes":3,"stderr_bytes":0,"duration_ms":12}"#;
        assert_eq!(row(old), "shell      /usr/bin/bash  exit 0  12ms");
        let completed = r#"{"event_type":"shell_completed","event_id":"evt_2","session_id":"s","timestamp":2,"work_id":"wrk_0a1b2c3d4e5f6a7b","binary":"/usr/bin/bash","command":"sleep 30","exit_code":137,"duration_ms":3000,"output_path":"/r/logs/wrk_0a1b2c3d4e5f6a7b.log","output_bytes":40,"status":"error","delivered_via":"task","stopped":"stalled"}"#;
        assert_eq!(
            row(completed),
            "shell_completed /usr/bin/bash  wrk_0a1b2c3d…  exit 137 ✗  stopped: stalled  3.0s  /r/logs/wrk_0a1b2c3d4e5f6a7b.log"
        );
    }

    #[test]
    fn trace_show_renders_the_code_mode_records() {
        let start = r#"{"event_type":"code_mode_instance_start","event_id":"evt_2","parent_id":"evt_1","session_id":"s","timestamp":2,"task_id":"tsk_1","artifact":"local/counter-tool","tool":"counter-tool","instance":1}"#;
        assert_eq!(
            row(start),
            "code_mode_instance_start local/counter-tool  instance 1"
        );
        let end = r#"{"event_type":"code_mode_instance_end","event_id":"evt_3","parent_id":"evt_1","session_id":"s","timestamp":3,"artifact":"local/counter-tool","tool":"counter-tool","instance":1,"reason":"trap","calls":2,"message":"tool 'counter-tool' trapped: wasm trap"}"#;
        assert_eq!(
            row(end),
            "code_mode_instance_end local/counter-tool  instance 1  trap  2 calls  tool 'counter-tool' trapped: wasm trap"
        );
        let session_end = r#"{"event_type":"code_mode_instance_end","event_id":"evt_4","parent_id":"evt_1","session_id":"s","timestamp":4,"artifact":"local/counter-tool","tool":"counter-tool","instance":2,"reason":"session_end","calls":1}"#;
        assert_eq!(
            row(session_end),
            "code_mode_instance_end local/counter-tool  instance 2  session_end  1 call"
        );
        let detach = r#"{"event_type":"code_mode_detach","event_id":"evt_5","parent_id":"evt_1","session_id":"s","timestamp":5,"task_id":"tsk_1","artifact":"local/counter-tool","tool":"counter-tool","instance":1,"work_id":"wrk_0a1b2c3d4e5f6a7b","after_ms":1004}"#;
        assert_eq!(
            row(detach),
            "code_mode_detach local/counter-tool  instance 1  wrk_0a1b2c3d…  after 1.0s"
        );
        let wait = r#"{"event_type":"background_command","event_id":"evt_6","parent_id":"evt_1","session_id":"s","timestamp":6,"task_id":"tsk_1","work_id":"wrk_0a1b2c3d4e5f6a7b","operation":"wait","state":"finished","waited_ms":3000,"output_bytes":7,"artifact":"local/counter-tool"}"#;
        assert_eq!(
            row(wait),
            "background_command wait  wrk_0a1b2c3d…  finished  local/counter-tool  waited 3.0s"
        );
    }

    #[test]
    fn background_command_row_names_the_operation_the_state_and_the_wait() {
        let line = r#"{"event_type":"background_command","event_id":"evt_4","parent_id":"evt_1","session_id":"s","timestamp":4,"task_id":"tsk_1","work_id":"wrk_0a1b2c3d4e5f6a7b","operation":"wait","state":"exited","exit_code":1,"waited_ms":312000,"output_bytes":900}"#;
        assert_eq!(
            row(line),
            "background_command wait  wrk_0a1b2c3d…  exited  exit 1  waited 312.0s"
        );
        let line = r#"{"event_type":"background_command","event_id":"evt_5","parent_id":"evt_1","session_id":"s","timestamp":5,"work_id":"wrk_0a1b2c3d4e5f6a7b","operation":"status","state":"running","output_bytes":12}"#;
        assert_eq!(
            row(line),
            "background_command status  wrk_0a1b2c3d…  running"
        );
    }

    #[test]
    fn shell_abandoned_row_says_the_result_is_lost() {
        let line = r#"{"event_type":"shell_abandoned","event_id":"evt_3","session_id":"s","timestamp":3,"work_id":"wrk_0a1b2c3d4e5f6a7b","binary":"/usr/bin/bash","command":"make -j8","running_ms":30000}"#;
        assert_eq!(
            row(line),
            "shell_abandoned /usr/bin/bash  wrk_0a1b2c3d…  still running after 30.0s  result lost"
        );
    }

    /// A lost command's row shares no shape with a completion's: no exit code, no status mark,
    /// no duration and no output path, because a lost command produced none of them.
    #[test]
    fn shell_lost_row_says_no_result_exists_and_names_who_reported_it() {
        let line = r#"{"event_type":"shell_lost","event_id":"evt_5","session_id":"ses_0a1b2c3d4e5f6a7b","timestamp":5,"work_id":"wrk_0a1b2c3d4e5f6a7b","binary":"/usr/bin/bash","command":"make -j8","detached_at_ms":1750,"reconciled_by_session":"ses_9f8e7d6c5b4a3210","reconciled_task_id":"tsk_3"}"#;
        let rendered = row(line);
        assert_eq!(
            rendered,
            "shell_lost /usr/bin/bash  wrk_0a1b2c3d…  detached at 1750  no result, reported by ses_9f8e7d6c…"
        );
        assert!(
            !rendered.contains("exit"),
            "a lost command asserts no exit code: {rendered}"
        );
    }

    fn record(line: &str) -> TraceRecord {
        TraceRecord {
            identity: serde_json::from_str::<EventIdentity>(line).unwrap_or_default(),
            event: serde_json::from_str::<TraceEvent>(line).expect("the record should parse"),
        }
    }

    const EFFECT_STARTED_SHELL: &str = r#"{"event_type":"effect_started","event_id":"evt_6","parent_id":"evt_2","session_id":"ses_0a1b2c3d4e5f6a7b","timestamp":6,"turn":1,"task_id":"tsk_1","effect_id":"eff_019a2b3c4d5e6f708192a3b4c5d6e7f8","kind":"shell","tool_name":"bash","tool_call_id":"toolu_1","binary":"/usr/bin/bash","command":"sleep 30","input":{"command":"sleep 30"},"input_bytes":22}"#;

    /// An `effect_started` no outcome names renders as its own row under its turn, saying so;
    /// `--verbose` adds the command.
    #[test]
    fn effect_started_row_without_an_outcome_says_no_outcome() {
        let records = vec![record(EFFECT_STARTED_SHELL)];
        let finished = finished_effect_ids(&records);
        assert_eq!(
            steps_row_with(&records[0], false, &finished).as_deref(),
            Some("effect_started bash  eff_019a2b3c…  no outcome")
        );
        assert_eq!(
            steps_row_with(&records[0], true, &finished).as_deref(),
            Some("effect_started bash  eff_019a2b3c…  no outcome  sleep 30")
        );
    }

    /// An `effect_started` its `tool_call` (or `shell`) names renders no row: the outcome's own
    /// row already says how the call ended.
    #[test]
    fn effect_started_row_is_absent_once_an_outcome_names_it() {
        for outcome in [
            r#"{"event_type":"tool_call","event_id":"evt_7","parent_id":"evt_2","session_id":"s","timestamp":7,"turn":1,"tool_name":"bash","input":{},"duration_ms":4,"status":"ok","effect_id":"eff_019a2b3c4d5e6f708192a3b4c5d6e7f8"}"#,
            r#"{"event_type":"skill_call","event_id":"evt_7","parent_id":"evt_2","session_id":"s","timestamp":7,"turn":1,"skill_name":"bash","duration_ms":4,"status":"ok","effect_id":"eff_019a2b3c4d5e6f708192a3b4c5d6e7f8"}"#,
            r#"{"event_type":"shell","event_id":"evt_8","parent_id":"evt_2","session_id":"s","timestamp":8,"turn":1,"binary":"/usr/bin/bash","command":"sleep 30","exit_code":0,"duration_ms":4,"effect_id":"eff_019a2b3c4d5e6f708192a3b4c5d6e7f8"}"#,
        ] {
            let records = vec![record(EFFECT_STARTED_SHELL), record(outcome)];
            let finished = finished_effect_ids(&records);
            assert_eq!(
                steps_row_with(&records[0], false, &finished),
                None,
                "{outcome}"
            );
            assert!(steps_row_with(&records[1], false, &finished).is_some());
        }
    }

    /// A resumed session's `effects_unfinished` names how many calls the resumed-from session left
    /// without an outcome, that session, and each call's effect id.
    #[test]
    fn effects_unfinished_row_names_the_session_and_each_effect() {
        let line = r#"{"event_type":"effects_unfinished","event_id":"evt_3","parent_id":"evt_1","session_id":"ses_9f8e7d6c5b4a3210","timestamp":3,"from_session":"ses_0a1b2c3d4e5f6a7b","effects":[{"effect_id":"eff_019a2b3c4d5e6f708192a3b4c5d6e7f8","kind":"shell","tool_name":"bash","tool_call_id":"toolu_1","binary":"/usr/bin/bash","command":"sleep 30","turn":1,"task_id":"tsk_1","started_at_ms":6},{"effect_id":"eff_019a2b3d00000000000000000000000f","kind":"tool_call","tool_name":"write-file","tool_call_id":null,"turn":1,"task_id":null,"started_at_ms":7}]}"#;
        assert_eq!(
            row(line),
            "effects_unfinished 2 from ses_0a1b2c3d…  no outcome: eff_019a2b3c…, eff_019a2b3d…"
        );
    }

    /// A `call_deadline` line renders as one row naming the role, the component, the call and
    /// the deadline it was stopped at.
    #[test]
    fn call_deadline_row_names_what_was_stopped_and_at_which_deadline() {
        let line = r#"{"event_type":"call_deadline","event_id":"evt_4","parent_id":"evt_1","session_id":"s","timestamp":4,"task_id":"tsk_1","component":"stall-driver","role":"driver","call":"run","deadline_seconds":3,"elapsed_ms":5002}"#;
        assert_eq!(
            row(line),
            "call_deadline  driver stall-driver run  stopped at 3s"
        );
    }

    /// The gateway timing renders on the `inference` row when the record carries it: both
    /// offsets, a reach with no response, and a gateway no request reached.
    #[test]
    fn gateway_timing_renders_on_the_inference_row() {
        let answered = r#"{"event_type":"inference","turn":0,"decision":"end_turn","stop_reason":"end_turn","tool_name":null,"gateway_reached_ms":12,"upstream_responded_ms":1400}"#;
        assert_eq!(
            row(answered),
            "turn 0  end_turn  gateway 12ms  responded 1.4s"
        );
        let slow = r#"{"event_type":"inference","turn":0,"decision":"error","stop_reason":"error","tool_name":null,"error_code":"driver_failed","error":"stopped","gateway_reached_ms":12,"upstream_responded_ms":null}"#;
        assert_eq!(
            row(slow),
            "turn 0  error  driver_failed  gateway 12ms  no response"
        );
        let never_sent = r#"{"event_type":"inference","turn":0,"decision":"error","stop_reason":"error","tool_name":null,"error_code":"driver_failed","error":"stopped","gateway_reached_ms":null,"upstream_responded_ms":null}"#;
        assert_eq!(
            row(never_sent),
            "turn 0  error  driver_failed  gateway not reached"
        );
    }

    /// A retry row names the attempt out of every attempt the call may make, the status, and the
    /// wait; a retry with no status names its reason instead.
    #[test]
    fn inference_retry_row_names_the_attempt_the_status_and_the_wait() {
        let line = r#"{"event_type":"inference_retry","event_id":"evt_5","parent_id":"evt_1","session_id":"s","timestamp":5,"turn":0,"task_id":"tsk_1","attempt":1,"max_retries":6,"reason":"status","provider_status":429,"error":"HTTP 429: slow down","delay_ms":1200,"retry_after_ms":1200,"charged_tokens":0}"#;
        assert_eq!(
            row(line),
            "inference_retry  attempt 1 of 7  HTTP 429  wait 1.2s"
        );
        let dropped = r#"{"event_type":"inference_retry","turn":2,"attempt":2,"max_retries":2,"reason":"connection","error":"request failed","delay_ms":15,"charged_tokens":0}"#;
        assert_eq!(
            row(dropped),
            "inference_retry  attempt 2 of 3  connection  wait 15ms"
        );
    }

    /// A hook's retry row ends on the hook's origin.
    #[test]
    fn inference_retry_row_of_a_hook_ends_on_its_origin() {
        let line = r#"{"event_type":"inference_retry","turn":0,"attempt":1,"max_retries":6,"reason":"driver","error":"stream broke","delay_ms":8,"charged_tokens":120,"origin":"hook:compact"}"#;
        assert_eq!(
            row(line),
            "inference_retry  attempt 1 of 7  driver  wait 8ms  hook:compact"
        );
    }

    /// An `inference` row names the attempts a retried call took and why a failed one stopped
    /// retrying; a record that carries neither renders as before.
    #[test]
    fn inference_retry_fields_render_on_the_inference_row() {
        let retried = r#"{"event_type":"inference","event_id":"evt_2","session_id":"s","timestamp":1,"turn":0,"task_id":"tsk_1","input_tokens":40,"output_tokens":5,"decision":"end_turn","stop_reason":"end_turn","tool_name":null,"attempts":2}"#;
        assert_eq!(row(retried), "turn 0  end_turn  attempts 2");
        let failed = r#"{"event_type":"inference","event_id":"evt_3","session_id":"s","timestamp":1,"turn":0,"task_id":"tsk_1","decision":"error","stop_reason":"error","tool_name":null,"error_code":"driver_error","error":"HTTP 503","provider_status":503,"attempts":3,"retry_stopped":"max_retries"}"#;
        assert_eq!(
            row(failed),
            "turn 0  error  driver_error  HTTP 503  attempts 3  retry stopped: max_retries"
        );
        let hook = r#"{"event_type":"inference","turn":0,"input_tokens":40,"output_tokens":5,"decision":"end_turn","tool_name":null,"origin":"hook:summarize","model":"m","attempts":2}"#;
        assert!(
            row(hook).ends_with("hook:summarize  end_turn  attempts 2"),
            "{}",
            row(hook)
        );
        let plain = r#"{"event_type":"inference","turn":1,"decision":"end_turn","stop_reason":"end_turn","tool_name":null}"#;
        assert_eq!(row(plain), "turn 1  end_turn");
    }

    /// A spend refusal names the limit, what was used of the ceiling and what the refused call
    /// needed, and a hook's refusal names the hook.
    #[test]
    fn spend_ceiling_reached_row_names_the_limit_and_the_numbers() {
        let line = r#"{"event_type":"spend_ceiling_reached","event_id":"evt_6","parent_id":"evt_1","session_id":"ses_0a1b2c3d4e5f6a7b","timestamp":6,"turn":3,"task_id":null,"limit":"session","ceiling":200000,"used":195400,"requested":12100}"#;
        assert_eq!(
            row(line),
            "spend_ceiling_reached session  used 195,400 of 200,000  needs 12,100"
        );
        let hook = line.replace(
            r#""requested":12100"#,
            r#""requested":12100,"origin":"hook:compact""#,
        );
        assert!(
            row(&hook).ends_with("needs 12,100  hook:compact"),
            "{}",
            row(&hook)
        );
    }

    /// A refused task's `steps` row names the cause and the task, and its `show` row names the
    /// task in full, the cause and the source. A record with no `reason` still parses.
    #[test]
    fn task_rejected_renders_a_steps_row_and_a_show_row() {
        let line = r#"{"event_type":"task_rejected","event_id":"evt_7","parent_id":"evt_1","session_id":"s","timestamp":7,"task_id":"tsk_0a1b2c3d4e5f6a7b","context_id":"ctx_1","source":"a2a","cause":"session_ended","reason":"task rejected: the session ended before this task started"}"#;
        assert_eq!(row(line), "task_rejected session_ended  tsk_0a1b2c3d…");

        let TraceEvent::TaskRejected(e) = serde_json::from_str::<TraceEvent>(line).unwrap() else {
            panic!("a task_rejected line parses as TaskRejected");
        };
        assert_eq!(
            rejected_show_row(&e),
            "task_rejected  tsk_0a1b2c3d4e5f6a7b  session_ended  source a2a"
        );

        let bare = r#"{"event_type":"task_rejected","task_id":"tsk_1","cause":"session_stopped"}"#;
        let TraceEvent::TaskRejected(e) = serde_json::from_str::<TraceEvent>(bare).unwrap() else {
            panic!("a task_rejected line without source or reason still parses");
        };
        assert_eq!(
            rejected_show_row(&e),
            "task_rejected  tsk_1  session_stopped  source unknown"
        );
    }

    /// A `task_canceled` row names a detached shell command as still running and a delegation as
    /// in flight, and says so when the record names nothing.
    #[test]
    fn task_canceled_names_detached_work_running_and_delegations_in_flight() {
        let line = r#"{"event_type":"task_canceled","task_id":"tsk_1","phase":"delegation","detached_work_ids":["wrk_1"],"delegation_ids":["dlg_1","dlg_2"]}"#;
        assert_eq!(
            row(line),
            "task_canceled delegation  still running: wrk_1; delegations in flight: dlg_1, dlg_2"
        );
        let bare = r#"{"event_type":"task_canceled","task_id":"tsk_1","phase":"turn","detached_work_ids":[],"delegation_ids":[]}"#;
        assert_eq!(row(bare), "task_canceled turn  nothing left running");
    }

    /// A `formation_ended` record's `steps` row and `show` row both name the formation.
    #[test]
    fn formation_ended_renders_a_steps_row_and_a_show_row() {
        let line = r#"{"event_type":"formation_ended","event_id":"evt_8","parent_id":"evt_1","session_id":"s","timestamp":8,"formation_id":"frm_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b"}"#;
        assert_eq!(
            row(line),
            "formation_ended frm_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b"
        );
        let TraceEvent::FormationEnded(e) = serde_json::from_str::<TraceEvent>(line).unwrap()
        else {
            panic!("a formation_ended line parses as FormationEnded");
        };
        assert_eq!(
            formation_ended_show_row(&e.formation_id),
            "formation_ended  frm_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b  the formation ended; this \
             session wound down"
        );
    }

    /// A `session_status` record renders as one row with the time left, turns, context, tokens and
    /// spend it returned; `"none"` and `"unknown"` read as written.
    #[test]
    fn session_status_renders_a_steps_row_and_a_show_row() {
        let line = r#"{"event_type":"session_status","event_id":"evt_9","parent_id":"evt_1","session_id":"s","timestamp":9,"task_id":"tsk_1","status":{"time":{"elapsed_secs":1834,"task_elapsed_secs":1790,"deadline":{"at":"2026-10-20T14:00:00Z","left_secs":5366}},"turns":{"used":42,"cap":"none"},"context":{"used_tokens":61234,"window_tokens":200000,"measured_by":"estimate"},"tokens":{"input":812345,"output":23456,"cached":600000,"cache_write":10000,"unreported_calls":0},"spend":{"tokens":835801,"ceiling":"none","machine":"none"}}}"#;
        assert_eq!(row(line), "session_status turns 42/none");
        let TraceEvent::SessionStatus(e) = serde_json::from_str::<TraceEvent>(line).unwrap() else {
            panic!("a session_status line parses as SessionStatus");
        };
        assert_eq!(
            session_status_row(&e.status),
            "session_status  elapsed 1,834s  left 5,366s  turns 42/none  context 61,234/200,000 \
             (estimate)  tokens in 812,345 out 23,456  spend 835,801/none"
        );
        let process = serde_json::json!({
            "time": {"elapsed_secs": 3, "task_elapsed_secs": 2, "deadline": "none"},
            "turns": {"used": 1, "cap": 10},
            "context": "unknown",
            "tokens": {"input": "unknown", "output": "unknown", "cached": "unknown",
                       "cache_write": "unknown", "unreported_calls": 1},
            "spend": {"tokens": 0, "ceiling": 1000, "machine": "none"},
        });
        assert_eq!(
            session_status_row(&process),
            "session_status  elapsed 3s  left none  turns 1/10  context unknown  tokens in unknown \
             out unknown  spend 0/1,000"
        );
    }

    /// The deadline notice and the deadline's end each render as one row, and `session_start`'s
    /// deadline as the Session section's `deadline:` line.
    #[test]
    fn deadline_records_render_a_steps_row_and_a_show_row() {
        let notice = r#"{"event_type":"deadline_notice","event_id":"evt_10","parent_id":"evt_1","session_id":"s","timestamp":10,"task_id":"tsk_1","tool_name":"sleep","deadline_at":"2026-10-20T14:00:00Z","left_secs":19,"notice_secs":20}"#;
        assert_eq!(row(notice), "deadline_notice sleep  19s left");
        let TraceEvent::DeadlineNotice(e) = serde_json::from_str::<TraceEvent>(notice).unwrap()
        else {
            panic!("a deadline_notice line parses as DeadlineNotice");
        };
        assert_eq!(
            deadline_notice_row(&e),
            "deadline_notice  sleep  19s left; the session ends at 2026-10-20T14:00:00Z"
        );

        let reached = r#"{"event_type":"deadline_reached","event_id":"evt_11","parent_id":"evt_1","session_id":"s","timestamp":11,"deadline_at":"2026-10-20T14:00:00Z","deadline_secs":30}"#;
        assert_eq!(row(reached), "deadline_reached 2026-10-20T14:00:00Z");
        let TraceEvent::DeadlineReached(e) = serde_json::from_str::<TraceEvent>(reached).unwrap()
        else {
            panic!("a deadline_reached line parses as DeadlineReached");
        };
        assert_eq!(
            deadline_reached_row(&e),
            "deadline_reached  2026-10-20T14:00:00Z  the --deadline of 30s fell; this session \
             wound down"
        );

        let deadline = SessionDeadline {
            at: "2026-10-20T14:00:00Z".to_string(),
            secs: 600,
            notice_secs: 60,
            source: None,
        };
        assert_eq!(
            session_deadline_line(&deadline),
            "2026-10-20T14:00:00Z  (600s after mur run started; notice 60s before)"
        );
        let own = SessionDeadline {
            source: Some("own".to_string()),
            ..deadline.clone()
        };
        assert_eq!(
            session_deadline_line(&own),
            session_deadline_line(&deadline)
        );
        let silent = SessionDeadline {
            notice_secs: 0,
            ..deadline
        };
        assert!(session_deadline_line(&silent).ends_with("; no notice)"));
    }

    /// An inherited deadline says so on the Session line, the `show` row and the `steps` row; an
    /// own one, and a record with no `source`, render as they always have.
    #[test]
    fn inherited_deadline_records_render_as_inherited() {
        let start =
            r#"{"at":"2026-10-20T14:00:00Z","secs":57,"notice_secs":5,"source":"inherited"}"#;
        let deadline: SessionDeadline = serde_json::from_str(start).unwrap();
        assert_eq!(
            session_deadline_line(&deadline),
            "2026-10-20T14:00:00Z  (inherited; 57s after mur run started; notice 5s before)"
        );

        let inherited = r#"{"event_type":"deadline_reached","event_id":"evt_11","parent_id":"evt_1","session_id":"s","timestamp":11,"deadline_at":"2026-10-20T14:00:00Z","deadline_secs":57,"source":"inherited"}"#;
        assert_eq!(
            row(inherited),
            "deadline_reached 2026-10-20T14:00:00Z  inherited"
        );
        let TraceEvent::DeadlineReached(e) = serde_json::from_str::<TraceEvent>(inherited).unwrap()
        else {
            panic!("a deadline_reached line parses as DeadlineReached");
        };
        assert_eq!(
            deadline_reached_row(&e),
            "deadline_reached  2026-10-20T14:00:00Z  the inherited deadline fell; this session \
             wound down"
        );

        let own = r#"{"event_type":"deadline_reached","event_id":"evt_11","parent_id":"evt_1","session_id":"s","timestamp":11,"deadline_at":"2026-10-20T14:00:00Z","deadline_secs":30,"source":"own"}"#;
        assert_eq!(row(own), "deadline_reached 2026-10-20T14:00:00Z");
        let TraceEvent::DeadlineReached(e) = serde_json::from_str::<TraceEvent>(own).unwrap()
        else {
            panic!("a deadline_reached line parses as DeadlineReached");
        };
        assert_eq!(
            deadline_reached_row(&e),
            "deadline_reached  2026-10-20T14:00:00Z  the --deadline of 30s fell; this session \
             wound down"
        );
    }

    /// A `spawner_ended` record's `steps` row names the spawning session, and its `show` row names
    /// the lineage, with `-` for a key the record omits.
    #[test]
    fn spawner_ended_renders_a_steps_row_and_a_show_row() {
        let line = r#"{"event_type":"spawner_ended","event_id":"evt_8","parent_id":"evt_1","session_id":"s","timestamp":8,"spawned_by":"ses_parent","delegation_id":"dlg_abc"}"#;
        assert_eq!(row(line), "spawner_ended ses_parent");
        let TraceEvent::SpawnerEnded(e) = serde_json::from_str::<TraceEvent>(line).unwrap() else {
            panic!("a spawner_ended line parses as SpawnerEnded");
        };
        assert_eq!(
            spawner_ended_show_row(&e),
            "spawner_ended  ses_parent  dlg_abc  the session that delegated to this one ended; \
             this session wound down"
        );

        let bare = r#"{"event_type":"spawner_ended","event_id":"evt_8","parent_id":"evt_1","session_id":"s","timestamp":8}"#;
        assert_eq!(row(bare), "spawner_ended -");
        let TraceEvent::SpawnerEnded(e) = serde_json::from_str::<TraceEvent>(bare).unwrap() else {
            panic!("a bare spawner_ended line parses as SpawnerEnded");
        };
        assert_eq!(
            spawner_ended_show_row(&e),
            "spawner_ended  -  -  the session that delegated to this one ended; this session \
             wound down"
        );
    }

    /// A `member_call_start` and its `member_call` render a `steps` row each, and join into one
    /// `show` row naming the call, the member, the callee's task and the status with its
    /// duration. A call that never started shows no task.
    #[test]
    fn member_call_records_render_steps_rows_and_one_show_row_per_call() {
        let start = r#"{"event_type":"member_call_start","event_id":"evt_4","parent_id":"evt_1","session_id":"s","timestamp":4,"task_id":"tsk_lead","call_id":"mcl_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b","member":"worker","member_task_id":"tsk_worker"}"#;
        let end = r#"{"event_type":"member_call","event_id":"evt_9","parent_id":"evt_1","session_id":"s","timestamp":9,"task_id":"tsk_lead","call_id":"mcl_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b","member":"worker","member_task_id":"tsk_worker","status":"completed","duration_ms":1500,"output":"WORKER-1","truncated":false,"delivered":true}"#;
        let refused = r#"{"event_type":"member_call","event_id":"evt_10","parent_id":"evt_1","session_id":"s","timestamp":10,"task_id":"tsk_lead","call_id":"mcl_2","member":"worker","status":"failed","duration_ms":3,"output":"no","truncated":false,"delivered":true}"#;
        assert_eq!(
            row(start),
            "member_call_start worker  mcl_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b  task tsk_worker"
        );
        assert_eq!(
            row(end),
            "member_call worker  mcl_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b  completed  1.5s"
        );

        let mut calls = Vec::new();
        for line in [start, end, refused] {
            match serde_json::from_str::<TraceEvent>(line).unwrap() {
                TraceEvent::MemberCallStart(e) => fold_member_call_start(&mut calls, e),
                TraceEvent::MemberCall(e) => fold_member_call(&mut calls, e),
                _ => unreachable!("a member call line"),
            }
        }
        let rows: Vec<String> = calls.iter().map(member_call_show_row).collect();
        assert_eq!(
            rows,
            [
                "mcl_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b  worker  tsk_worker  completed in 1.5s",
                "mcl_2  worker  (not started)  failed in 3ms",
            ]
        );
    }

    /// A `member_call_busy` renders a `steps` row naming the member, the call and the offer, and
    /// folds into its call's `show` row as a busy count: a call later taken shows the callee's
    /// task, and one turned away busy and nothing since is outstanding and not started.
    #[test]
    fn member_call_busy_renders_a_steps_row_and_counts_on_its_call_s_show_row() {
        let busy = |offer: u32, call: &str, at: u64| {
            format!(
                r#"{{"event_type":"member_call_busy","event_id":"evt_{at}","parent_id":"evt_1","session_id":"s","timestamp":{at},"task_id":"tsk_lead","call_id":"{call}","member":"reviewer","offer":{offer},"waited_ms":{at},"message":"task rejected: capsule is busy"}}"#
            )
        };
        let start = r#"{"event_type":"member_call_start","event_id":"evt_40","parent_id":"evt_1","session_id":"s","timestamp":4000,"task_id":"tsk_lead","call_id":"mcl_1","member":"reviewer","member_task_id":"tsk_reviewer"}"#;
        let end = r#"{"event_type":"member_call","event_id":"evt_90","parent_id":"evt_1","session_id":"s","timestamp":9000,"task_id":"tsk_lead","call_id":"mcl_1","member":"reviewer","member_task_id":"tsk_reviewer","status":"completed","duration_ms":9000,"output":"ok","truncated":false,"delivered":true}"#;
        assert_eq!(
            row(&busy(2, "mcl_1", 1100)),
            "member_call_busy reviewer  mcl_1  offer 2 turned away busy"
        );

        let mut calls = Vec::new();
        for line in [
            busy(1, "mcl_1", 1),
            busy(1, "mcl_2", 2),
            busy(2, "mcl_1", 1100),
            busy(3, "mcl_1", 3200),
            start.to_string(),
            end.to_string(),
        ] {
            match serde_json::from_str::<TraceEvent>(&line).unwrap() {
                TraceEvent::MemberCallBusy(e) => fold_member_call_busy(&mut calls, e),
                TraceEvent::MemberCallStart(e) => fold_member_call_start(&mut calls, e),
                TraceEvent::MemberCall(e) => fold_member_call(&mut calls, e),
                _ => unreachable!("a member call line"),
            }
        }
        let rows: Vec<String> = calls.iter().map(member_call_show_row).collect();
        assert_eq!(
            rows,
            [
                "mcl_1  reviewer  tsk_reviewer  completed in 9.0s  busy ×3",
                "mcl_2  reviewer  (not started)  outstanding  busy ×1",
            ]
        );
    }

    /// A `tools_refreshed` line parses into its own variant rather than falling through to
    /// `Unknown`, and its row names the trigger, what entered and left the array, and the turn.
    #[test]
    fn tools_refreshed_renders_a_steps_row() {
        let line = r#"{"event_type":"tools_refreshed","event_id":"evt_5","parent_id":"evt_1","session_id":"s","timestamp":5,"turn":3,"task_id":"tsk_1","trigger":"compaction","added":["aaa-late-skill"],"removed":["old-tool"],"tools":["aaa-late-skill","zzz-existing-tool"]}"#;
        let TraceEvent::ToolsRefreshed(e) = serde_json::from_str::<TraceEvent>(line).unwrap()
        else {
            panic!("a tools_refreshed line parses as ToolsRefreshed");
        };
        assert_eq!(e.turn, 3);
        assert_eq!(e.trigger, "compaction");
        assert_eq!(
            row(line),
            "tools_refreshed compaction  +aaa-late-skill  -old-tool  turn 3"
        );
    }

    /// A `task_continued` line parses into its own variant, and its row gives the continuation's
    /// number, how many answers and outcomes it delivered, and how long the task waited. A line
    /// missing every optional field still parses.
    #[test]
    fn task_continued_renders_a_steps_row() {
        let line = r#"{"event_type":"task_continued","event_id":"evt_7","parent_id":"evt_2","session_id":"s","timestamp":7,"task_id":"tsk_1","continuation_number":1,"member_calls":["mcl_1","mcl_2","mcl_3"],"delegations":["dlg_1"],"waited_ms":12345,"turns_remaining":7}"#;
        assert_eq!(
            row(line),
            "task_continued continuation 1  3 member answer(s)  1 delegation outcome(s)  waited \
             12.3s"
        );
        let bare =
            r#"{"event_type":"task_continued","event_id":"evt_8","session_id":"s","timestamp":8}"#;
        let TraceEvent::TaskContinued(e) = serde_json::from_str::<TraceEvent>(bare).unwrap() else {
            panic!("a task_continued line parses as TaskContinued");
        };
        assert!(e.member_calls.is_empty() && e.delegations.is_empty());
        assert_eq!(e.waited_ms, 0);
    }

    const KEEP_WORKING_1: &str = r#"{"event_type":"keep_working","event_id":"evt_k1","parent_id":"evt_2","session_id":"s","timestamp":7,"task_id":"tsk_1","number":1,"limit":2,"turns_remaining":null,"message_bytes":66}"#;
    const KEEP_WORKING_2: &str = r#"{"event_type":"keep_working","event_id":"evt_k2","parent_id":"evt_2","session_id":"s","timestamp":8,"task_id":"tsk_1","number":2,"limit":2,"turns_remaining":5,"message_bytes":66}"#;

    /// A `keep_working` line parses into its own variant and its steps row gives the
    /// continuation's number, the limit, the turns left and the message's size. A line missing
    /// every field still parses.
    #[test]
    fn keep_working_renders_a_steps_row() {
        assert_eq!(
            row(KEEP_WORKING_1),
            "keep_working 1 of 2  turns remaining no cap  message 66 bytes"
        );
        assert_eq!(
            row(KEEP_WORKING_2),
            "keep_working 2 of 2  turns remaining 5  message 66 bytes"
        );
        let bare =
            r#"{"event_type":"keep_working","event_id":"evt_k3","session_id":"s","timestamp":9}"#;
        let TraceEvent::KeepWorking(e) = serde_json::from_str::<TraceEvent>(bare).unwrap() else {
            panic!("a keep_working line parses as KeepWorking");
        };
        assert_eq!(
            (e.number, e.limit, e.turns_remaining, e.message_bytes),
            (0, 0, None, 0)
        );
    }

    fn task_lines(task_end: &str) -> String {
        format!(
            "{UNENDED_START}\n\
             {{\"event_type\":\"task_start\",\"event_id\":\"evt_2\",\"session_id\":\"s\",\"timestamp\":2,\"task_id\":\"tsk_1\",\"context_id\":\"ctx\",\"source\":\"task.md\",\"input_bytes\":4}}\n\
             {KEEP_WORKING_1}\n{KEEP_WORKING_2}\n\
             {{\"event_type\":\"task_end\",\"event_id\":\"evt_9\",\"session_id\":\"s\",\"timestamp\":9,\"task_id\":\"tsk_1\",\"exit_status\":\"ok\",\"duration_ms\":10,\"turns\":3,\"input_tokens\":1,\"output_tokens\":1,\"tool_calls\":0,\"shell_calls\":0,\"reopen_count\":0{task_end}}}\n"
        )
    }

    /// `show` gives one Turns-section row per `keep_working` record and one `kept working:` line
    /// per task that carries `task_end.keep_working`, naming what stopped it.
    #[test]
    fn show_renders_keep_working_records_and_the_task_s_summary() {
        let (_dir, path) = trace_of(&task_lines(
            r#","keep_working":{"used":2,"limit":2,"stopped_by":"limit"}"#,
        ));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(
            metrics.keep_working_rows,
            [
                "keep working: 1 of 2  turns remaining no cap  message 66 bytes",
                "keep working: 2 of 2  turns remaining 5  message 66 bytes",
            ]
        );
        assert_eq!(
            metrics.kept_working,
            ["kept working: 2 of 2 (stopped by limit)"]
        );

        let (_dir, path) = trace_of(&task_lines(
            r#","keep_working":{"used":1,"limit":1000,"stopped_by":null}"#,
        ));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(metrics.kept_working, ["kept working: 1 of 1000"]);
    }

    /// A trace with no `keep_working` records and no `task_end.keep_working` adds nothing.
    #[test]
    fn show_without_keep_working_adds_no_line() {
        let (_dir, path) = trace_of(&format!("{UNENDED_START}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert!(metrics.keep_working_rows.is_empty());
        assert!(metrics.kept_working.is_empty());
    }

    /// A `session_status` row names `keep_working` only when the session reported an object.
    #[test]
    fn session_status_row_names_keep_working_only_when_set() {
        let mut status = serde_json::json!({
            "time": {"elapsed_secs": 3, "task_elapsed_secs": 2, "deadline": "none"},
            "turns": {"used": 1, "cap": "none"},
            "context": "unknown",
            "tokens": {"input": 1, "output": 2},
            "spend": {"tokens": 3, "ceiling": "none"},
        });
        let without = session_status_row(&status);
        status["keep_working"] = serde_json::json!("none");
        assert_eq!(session_status_row(&status), without);
        status["keep_working"] = serde_json::json!({"used": 1, "left": 1});
        assert_eq!(
            session_status_row(&status),
            format!("{without}  keep_working 1 used 1 left")
        );
    }

    const DONE_CHECK_1: &str = r#"{"event_type":"done_check","event_id":"evt_d1","parent_id":"evt_2","session_id":"s","timestamp":7,"task_id":"tsk_1","number":1,"command":"bash -c 'exit 3'","outcome":"failed","exit_code":3,"duration_ms":41,"stdout_bytes":14,"stderr_bytes":0,"truncated":false,"resource_limit":null,"reopened":true,"reopens_left":0,"turns_remaining":null}"#;
    const DONE_CHECK_2: &str = r#"{"event_type":"done_check","event_id":"evt_d2","parent_id":"evt_2","session_id":"s","timestamp":8,"task_id":"tsk_1","number":2,"command":"bash -c 'sleep 9'","outcome":"timed_out","exit_code":null,"duration_ms":2004,"stdout_bytes":0,"stderr_bytes":0,"truncated":false,"resource_limit":null,"reopened":false,"reopens_left":0,"turns_remaining":3}"#;

    /// A `done_check` line parses into its own variant and its steps row gives the run's number,
    /// outcome, exit code, duration and whether it reopened the task. A line missing every field
    /// still parses.
    #[test]
    fn done_check_renders_a_steps_row() {
        assert_eq!(
            row(DONE_CHECK_1),
            "done_check 1: failed exit 3  41 ms  reopened"
        );
        assert_eq!(
            row(DONE_CHECK_2),
            "done_check 2: timed_out exit -  2004 ms  not reopened"
        );
        let bare =
            r#"{"event_type":"done_check","event_id":"evt_d3","session_id":"s","timestamp":9}"#;
        let TraceEvent::DoneCheck(e) = serde_json::from_str::<TraceEvent>(bare).unwrap() else {
            panic!("a done_check line parses as DoneCheck");
        };
        assert_eq!(
            (
                e.number,
                e.outcome.as_str(),
                e.exit_code,
                e.duration_ms,
                e.reopened
            ),
            (0, "", None, 0, false)
        );
    }

    fn done_check_task_lines(task_end: &str) -> String {
        format!(
            "{UNENDED_START}\n\
             {{\"event_type\":\"task_start\",\"event_id\":\"evt_2\",\"session_id\":\"s\",\"timestamp\":2,\"task_id\":\"tsk_1\",\"context_id\":\"ctx\",\"source\":\"task.md\",\"input_bytes\":4}}\n\
             {DONE_CHECK_1}\n{DONE_CHECK_2}\n\
             {{\"event_type\":\"task_end\",\"event_id\":\"evt_9\",\"session_id\":\"s\",\"timestamp\":9,\"task_id\":\"tsk_1\",\"exit_status\":\"ok\",\"duration_ms\":10,\"turns\":3,\"input_tokens\":1,\"output_tokens\":1,\"tool_calls\":0,\"shell_calls\":0,\"reopen_count\":0{task_end}}}\n"
        )
    }

    /// `show` gives one Turns-section line per `done_check` record and one `done check:` line per
    /// task that carries `task_end.done_check`, naming what stopped it.
    #[test]
    fn show_renders_done_check_records_and_the_task_s_summary() {
        let (_dir, path) = trace_of(&done_check_task_lines(
            r#","done_check":{"runs":2,"reopens":1,"limit":1,"met":false,"stopped_by":"limit"}"#,
        ));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert_eq!(
            metrics.done_check_rows,
            [
                "done check 1: failed exit 3  41 ms  reopened",
                "done check 2: timed_out exit -  2004 ms  not reopened",
            ]
        );
        assert_eq!(
            metrics.done_checked,
            ["done check: not met  reopens 1 of 1 (stopped by limit)"]
        );

        for (end, line) in [
            (
                r#","done_check":{"runs":2,"reopens":1,"limit":3,"met":true,"stopped_by":null}"#,
                "done check: met  reopens 1 of 3",
            ),
            (
                r#","done_check":{"runs":0,"reopens":0,"limit":3,"met":null,"stopped_by":"deadline"}"#,
                "done check: not run  reopens 0 of 3 (stopped by deadline)",
            ),
        ] {
            let (_dir, path) = trace_of(&done_check_task_lines(end));
            let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
            assert_eq!(metrics.done_checked, [line]);
        }
    }

    /// A trace with no `done_check` records and no `task_end.done_check` adds nothing.
    #[test]
    fn show_without_done_check_adds_no_line() {
        let (_dir, path) = trace_of(&format!("{UNENDED_START}\n"));
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        assert!(metrics.done_check_rows.is_empty());
        assert!(metrics.done_checked.is_empty());
    }

    /// A `session_status` row names `done_check` only when the session reported an object.
    #[test]
    fn session_status_row_names_done_check_only_when_set() {
        let mut status = serde_json::json!({
            "time": {"elapsed_secs": 3, "task_elapsed_secs": 2, "deadline": "none"},
            "turns": {"used": 1, "cap": "none"},
            "context": "unknown",
            "tokens": {"input": 1, "output": 2},
            "spend": {"tokens": 3, "ceiling": "none"},
        });
        let without = session_status_row(&status);
        status["done_check"] = serde_json::json!("none");
        assert_eq!(session_status_row(&status), without);
        status["done_check"] = serde_json::json!({"used": 1, "left": 2});
        assert_eq!(
            session_status_row(&status),
            format!("{without}  done_check 1 used 2 left")
        );
    }

    /// A `tool_input_refused` line parses into its own variant, and its row names the tool and
    /// every field the call lacked.
    #[test]
    fn tool_input_refused_renders_a_steps_row() {
        let line = r#"{"event_type":"tool_input_refused","event_id":"evt_6","parent_id":"evt_2","session_id":"s","timestamp":6,"turn":1,"tool_name":"murmur-tool-editor","tool_call_id":null,"missing":["operation","dest_path"],"reason":"murmur-tool-editor: missing required fields \"operation\", \"dest_path\""}"#;
        let TraceEvent::ToolInputRefused(e) = serde_json::from_str::<TraceEvent>(line).unwrap()
        else {
            panic!("a tool_input_refused line parses as ToolInputRefused");
        };
        assert_eq!(e.missing, ["operation", "dest_path"]);
        assert_eq!(
            row(line),
            "tool_input_refused murmur-tool-editor  missing operation, dest_path"
        );
    }

    /// A `record_check_failed` line renders one row naming the rewrite, the fault count and the
    /// first fault.
    #[test]
    fn record_check_failed_renders_a_steps_row() {
        let line = r#"{"event_type":"record_check_failed","event_id":"evt_7","parent_id":"evt_2","session_id":"s","timestamp":7,"turn":1,"task_id":"tsk_1","rewrite":"compaction","messages":2,"faults_total":2,"faults":[{"check":"unanswered_tool_call","index":0,"message_id":"msg_1","tool_call_id":"toolu_ls","detail":"d"},{"check":"orphaned_tool_result","index":1,"message_id":"msg_2","tool_call_id":null,"detail":"d"}]}"#;
        assert_eq!(
            row(line),
            "record_check_failed compaction  2 faults  first: unanswered_tool_call at 0"
        );
        let truncation = r#"{"event_type":"record_check_failed","event_id":"evt_8","parent_id":"evt_1","session_id":"s","timestamp":8,"turn":null,"task_id":null,"rewrite":"truncation","messages":2,"faults_total":1,"faults":[{"check":"orphaned_tool_result","index":0,"message_id":null,"tool_call_id":"c1","detail":"d"}]}"#;
        assert_eq!(
            row(truncation),
            "record_check_failed truncation  1 faults  first: orphaned_tool_result at 0"
        );
    }

    /// A trace holding none of these records renders exactly as it did without them: the reader
    /// skips what it does not know rather than failing the parse.
    #[test]
    fn an_unknown_event_type_still_renders_nothing() {
        let line = r#"{"event_type":"not_an_event_this_reader_knows","event_id":"evt_4","session_id":"s","timestamp":4}"#;
        let record = TraceRecord {
            identity: serde_json::from_str::<EventIdentity>(line).unwrap_or_default(),
            event: serde_json::from_str::<TraceEvent>(line).expect("an unknown type still parses"),
        };
        assert!(steps_row(&record, false).is_none());
    }

    fn skill_record(line: &str) -> SkillCallRecord {
        let TraceEvent::SkillCall(e) = serde_json::from_str::<TraceEvent>(line).unwrap() else {
            panic!("a skill_call line parses as SkillCall");
        };
        SkillCallRecord {
            turn: e.turn,
            untrusted: e.untrusted_marker(),
            skill_name: e.skill_name,
            status: e.status,
            duration_ms: e.duration_ms,
        }
    }

    /// A runtime-origin skill call is annotated on both surfaces; an operator one, and one from a
    /// trace predating the keys, renders exactly as a skill call always did.
    #[test]
    fn runtime_origin_skill_call_rows_are_annotated_only_when_untrusted() {
        let runtime = r#"{"event_type":"skill_call","event_id":"evt_3","parent_id":"evt_2","session_id":"s","timestamp":3,"turn":1,"task_id":"tsk_1","skill_name":"pulled-style","output_bytes":40,"duration_ms":2,"status":"ok","origin":"runtime","trust":"untrusted"}"#;
        let operator = r#"{"event_type":"skill_call","event_id":"evt_4","parent_id":"evt_2","session_id":"s","timestamp":4,"turn":1,"task_id":"tsk_1","skill_name":"house-style","output_bytes":40,"duration_ms":2,"status":"ok","origin":"operator","trust":"trusted"}"#;
        let older = r#"{"event_type":"skill_call","session_id":"s","timestamp":4,"turn":1,"skill_name":"house-style","output_bytes":40,"duration_ms":2,"status":"ok"}"#;

        assert_eq!(
            row(runtime),
            "skill_call pulled-style  2ms  ✓ (runtime/untrusted)"
        );
        assert_eq!(row(operator), "skill_call house-style  2ms  ✓");
        assert_eq!(row(older), row(operator));

        assert_eq!(
            skill_call_show_entry(&skill_record(runtime)),
            "pulled-style 2ms ✓ runtime/untrusted"
        );
        assert_eq!(
            skill_call_show_entry(&skill_record(operator)),
            "house-style 2ms ✓"
        );
        assert_eq!(
            skill_call_show_entry(&skill_record(older)),
            "house-style 2ms ✓"
        );
    }

    #[test]
    fn runtime_origin_artifact_pulled_renders_a_steps_row_and_a_show_row() {
        let line = r#"{"event_type":"artifact_pulled","event_id":"evt_9","parent_id":null,"session_id":"ses_1","timestamp":9,"name":"pulled-style","version":"0.1.0","runtime":"skill","origin":"runtime","session":"ses_1","trust":"untrusted"}"#;
        assert_eq!(
            row(line),
            "artifact_pulled pulled-style@0.1.0 (runtime/untrusted)"
        );
        let TraceEvent::ArtifactPulled(e) = serde_json::from_str::<TraceEvent>(line).unwrap()
        else {
            panic!("an artifact_pulled line parses as ArtifactPulled");
        };
        assert_eq!(
            artifact_pulled_show_row(&e),
            "  pulled-style@0.1.0  skill  runtime/untrusted"
        );

        let line = line.replace(
            r#""trust":"untrusted"}"#,
            r#""trust":"untrusted","fetched_from":"github:ana/artifacts","owner_id":4242}"#,
        );
        let TraceEvent::ArtifactPulled(e) = serde_json::from_str::<TraceEvent>(&line).unwrap()
        else {
            panic!("an artifact_pulled line parses as ArtifactPulled");
        };
        assert_eq!(
            artifact_pulled_show_row(&e),
            "  pulled-style@0.1.0  skill  runtime/untrusted  from github:ana/artifacts"
        );
    }

    /// The Session block names each runtime pin and its puller, and says nothing for a session
    /// with none — including one whose `session_start` predates the key.
    #[test]
    fn runtime_origin_session_block_names_each_runtime_pin() {
        let with = r#"{"event_type":"session_start","session_id":"s","capsule_name":"c","capsule_version":"0.1.0","model":"m","max_turns":5,"runtime_artifacts":[{"name":"pulled-style","version":"0.1.0","origin":"runtime","session":"ses_puller","trust":"untrusted"},{"name":"fetcher","version":"1.0.0","origin":"runtime","session":"ses_other","trust":"untrusted"}]}"#;
        let empty = r#"{"event_type":"session_start","session_id":"s","capsule_name":"c","capsule_version":"0.1.0","model":"m","max_turns":5,"runtime_artifacts":[]}"#;
        let older = r#"{"event_type":"session_start","session_id":"s","capsule_name":"c","capsule_version":"0.1.0","model":"m","max_turns":5}"#;
        let pins = |line: &str| {
            let TraceEvent::SessionStart(e) = serde_json::from_str::<TraceEvent>(line).unwrap()
            else {
                panic!("a session_start line parses as SessionStart");
            };
            runtime_pins_line(&e.runtime_artifacts)
        };

        assert_eq!(
            pins(with).as_deref(),
            Some(
                "runtime pins: pulled-style@0.1.0 (pulled by ses_puller), fetcher@1.0.0 (pulled by \
                 ses_other)"
            )
        );
        assert_eq!(pins(empty), None);
        assert_eq!(pins(older), None);
    }

    fn formation_member(
        session_id: &str,
        member: Option<&str>,
        capsule: &str,
        callees: &[&str],
    ) -> RecordedMember {
        RecordedMember {
            session_id: session_id.to_string(),
            session_dir: PathBuf::from("/records").join(session_id),
            capsule: capsule.to_string(),
            member: member.map(str::to_string),
            callees: callees.iter().map(|c| c.to_string()).collect(),
            spawned_by: None,
            exit_status: Some("completed".to_string()),
            delegated_children: Vec::new(),
            calls_made: Vec::new(),
            tasks_received: Vec::new(),
            requests_made: Vec::new(),
        }
    }

    /// A member row names the session, its roster name (`-` for none), its capsule and its
    /// ending in aligned columns, then who delegated it and whom it may call.
    #[test]
    fn formation_member_rows_name_each_member_and_whom_it_may_call() {
        let lead = formation_member("ses_a", Some("lead"), "team@0.1.0", &["w1", "w2"]);
        let w1 = formation_member("ses_b", Some("w1"), "worker@0.1.0", &[]);
        let mut child = formation_member("ses_c", None, "helper@1.2.30", &[]);
        child.spawned_by = Some("ses_b".to_string());
        child.exit_status = None;
        assert_eq!(
            formation_member_lines(&[lead, w1, child]),
            [
                "ses_a                                 lead  team@0.1.0     completed  may call w1, w2",
                "ses_b                                 w1    worker@0.1.0   completed",
                "ses_c                                 -     helper@1.2.30  no session_end  spawned by ses_b",
            ]
        );
    }

    fn formation_call(
        depth: usize,
        call_id: Option<&str>,
        pair: (&str, &str),
        ending: CallEnding,
        gap: Option<crate::formation_trace::CallGap>,
    ) -> FormationCall {
        FormationCall {
            depth,
            call_id: call_id.map(str::to_string),
            caller: pair.0.to_string(),
            callee: pair.1.to_string(),
            started_ms: 0,
            ending,
            gap,
            calling_task_id: None,
            member_task_id: None,
            busy_offers: 0,
            no_answer_below: Vec::new(),
            request_note: None,
        }
    }

    /// A `member_call` that names members its callee had no answer from carries them, as `no
    /// answer below: …`, on its `steps` row, its Member calls row and its formation call row; a
    /// line without the field renders as before.
    #[test]
    fn a_call_with_no_answer_below_names_those_members_on_every_row() {
        let no_answer = r#"{"event_type":"member_call","event_id":"evt_9","parent_id":"evt_1","session_id":"s","timestamp":9,"task_id":"tsk_lead","call_id":"mcl_1","member":"p","member_task_id":"tsk_p","status":"no_answer","duration_ms":2500,"output":"q gave no answer","truncated":false,"delivered":true,"no_answer_below":[{"member":"q","status":"timed_out"},{"member":"r","status":"rejected"}]}"#;
        let plain = r#"{"event_type":"member_call","event_id":"evt_10","parent_id":"evt_1","session_id":"s","timestamp":10,"task_id":"tsk_lead","call_id":"mcl_2","member":"w","member_task_id":"tsk_w","status":"completed","duration_ms":3,"output":"ok","truncated":false,"delivered":true}"#;
        assert_eq!(
            row(no_answer),
            "member_call p  mcl_1  no_answer  2.5s  no answer below: q (timed_out), r (rejected)"
        );
        assert_eq!(row(plain), "member_call w  mcl_2  completed  3ms");

        let mut calls = Vec::new();
        for line in [no_answer, plain] {
            let TraceEvent::MemberCall(e) = serde_json::from_str::<TraceEvent>(line).unwrap()
            else {
                unreachable!("a member_call line");
            };
            fold_member_call(&mut calls, e);
        }
        let rows: Vec<String> = calls.iter().map(member_call_show_row).collect();
        assert_eq!(
            rows,
            [
                "mcl_1  p  tsk_p  no_answer in 2.5s  no answer below: q (timed_out), r (rejected)",
                "mcl_2  w  tsk_w  completed in 3ms",
            ]
        );

        let below = calls[0].no_answer_below.clone();
        let ended = CallEnding::Ended {
            status: "no_answer".to_string(),
            duration_ms: 2500,
            delivered: true,
        };
        let listed = formation_row_lines(&[FormationRow::Call(FormationCall {
            busy_offers: 1,
            no_answer_below: below,
            ..formation_call(0, Some("mcl_1"), ("lead", "p"), ended, None)
        })]);
        assert_eq!(
            listed,
            ["mcl_1  lead → p  no_answer  2.5s  delivered  busy ×1; no answer below: q (timed_out), \
              r (rejected)"]
        );
    }

    /// A member request's row reads `<mrq id>  <caller> → <callee>  <status>  <duration>` with no
    /// delivery and a note that begins `via <role> <component>`: a joined request's status and
    /// duration are its callee task's, a refused one has no duration, a failed one has its own.
    /// Each counts on the `calls:` line, and its `steps` row names its outcome and component.
    #[test]
    fn member_request_rows_render_their_callee_status_and_via_note() {
        use crate::formation_trace::CallGap;
        let request = |id: &str, pair: (&str, &str), ending: CallEnding, note: &str| {
            FormationRow::Call(FormationCall {
                request_note: Some(note.to_string()),
                ..formation_call(0, Some(id), pair, ending, None)
            })
        };
        let rows = [
            request(
                "mrq_0193a1",
                ("planner", "coder"),
                CallEnding::TaskEnded {
                    status: "completed".to_string(),
                    duration_ms: 1500,
                },
                "via tool formation-probe",
            ),
            request(
                "mrq_0193a2",
                ("planner", "reviewer"),
                CallEnding::Refused,
                "via tool formation-probe; not_a_callee",
            ),
            request(
                "mrq_0193a3",
                ("planner", "coder"),
                CallEnding::Failed { duration_ms: 7 },
                "via tool formation-probe; connection_failed",
            ),
            FormationRow::Call(FormationCall {
                request_note: Some("via hook audit".to_string()),
                ..formation_call(
                    0,
                    Some("mrq_0193a4"),
                    ("planner", "ghost"),
                    CallEnding::Unknown,
                    Some(CallGap::CalleeTraceNotFound),
                )
            }),
        ];
        assert_eq!(
            formation_row_lines(&rows),
            [
                "mrq_0193a1  planner → coder     completed  1.5s    via tool formation-probe",
                "mrq_0193a2  planner → reviewer  refused    -       via tool formation-probe; not_a_callee",
                "mrq_0193a3  planner → coder     failed     7ms     via tool formation-probe; connection_failed",
                "mrq_0193a4  planner → ghost     unknown    -       via hook audit; ghost's trace not found",
            ]
        );
        assert_eq!(formation_summary_lines(&rows), ["calls:      4"]);

        let sent = r#"{"event_type":"member_request","event_id":"evt_2","parent_id":"evt_1","session_id":"s","timestamp":9,"call_id":"mrq_0193a1","task_id":"tsk_p","member":"coder","component":"formation-probe","role":"tool","via":"wasi_http","outcome":"sent","http_status":200,"member_task_id":"tsk_c","duration_ms":12}"#;
        let refused = r#"{"event_type":"member_request","event_id":"evt_3","parent_id":"evt_1","session_id":"s","timestamp":9,"call_id":"mrq_0193a2","task_id":"tsk_p","member":"reviewer","component":"formation-probe","role":"tool","via":"wasi_http","outcome":"refused","reason":"not_a_callee","duration_ms":0}"#;
        assert_eq!(
            row(sent),
            "member_request coder  mrq_0193a1  sent  200  12ms  via tool formation-probe"
        );
        assert_eq!(
            row(refused),
            "member_request reviewer  mrq_0193a2  refused not_a_callee  0ms  via tool formation-probe"
        );
    }

    /// A `network_request` row names the method, scheme and host, the outcome with its reason,
    /// the status, both body sizes, the duration and the sending component; a refused request
    /// has no status and no sizes. Neither hash is shown.
    #[test]
    fn network_request_rows_render_their_route_outcome_and_sizes() {
        let sent = r#"{"event_type":"network_request","event_id":"evt_2","parent_id":"evt_1","session_id":"s","timestamp":9,"task_id":"tsk_1","component":"fetcher","role":"tool","route":"direct","scheme":"https","host":"api.example.com","method":"GET","outcome":"sent","http_status":200,"request_bytes":12,"response_bytes":4100,"request_sha256":"aa","response_sha256":"bb","duration_ms":38}"#;
        let refused = r#"{"event_type":"network_request","event_id":"evt_3","parent_id":"evt_1","session_id":"s","timestamp":9,"component":"probe-capsule","role":"capsule","route":"direct","scheme":"https","host":"blocked.example.com","method":"GET","outcome":"refused","reason":"not_allowed","duration_ms":0}"#;
        assert_eq!(
            row(sent),
            "network_request  GET https api.example.com  sent  200  12B→4.1KB  38ms  via tool fetcher"
        );
        assert_eq!(
            row(refused),
            "network_request  GET https blocked.example.com  refused not_allowed  0ms  via capsule probe-capsule"
        );
    }

    /// A call row reads `<call id>  <caller> → <callee>  <status>  <duration>  <delivery>` and its
    /// note, indented two spaces per depth with every column aligned; an outstanding or unknown
    /// call has no duration and no delivery.
    #[test]
    fn formation_call_rows_are_nested_aligned_and_carry_their_gap_note() {
        use crate::formation_trace::CallGap;
        let ended = |status: &str, duration_ms: u64, delivered: bool| CallEnding::Ended {
            status: status.to_string(),
            duration_ms,
            delivered,
        };
        let calls = [
            formation_call(
                0,
                Some("mcl_1"),
                ("chief", "lead-b"),
                ended("completed", 12_300, true),
                None,
            ),
            formation_call(
                1,
                Some("mcl_2"),
                ("lead-b", "worker-b4"),
                ended("rejected", 4, true),
                Some(CallGap::NeverHeld),
            ),
            FormationCall {
                busy_offers: 3,
                ..formation_call(
                    1,
                    Some("mcl_3"),
                    ("lead-b", "w"),
                    ended("abandoned", 900, false),
                    None,
                )
            },
            formation_call(
                0,
                Some("mcl_4"),
                ("chief", "lead-a"),
                CallEnding::Outstanding,
                Some(CallGap::CalleeTaskEnded(None)),
            ),
            formation_call(
                0,
                None,
                ("ghost", "lead-a"),
                CallEnding::Unknown,
                Some(CallGap::CallerTraceNotFound(Some("completed".to_string()))),
            ),
        ];
        assert_eq!(
            formation_row_lines(&calls.map(FormationRow::Call)),
            [
                "mcl_1         chief → lead-b      completed    12.3s  delivered",
                "  mcl_2       lead-b → worker-b4  rejected     4ms    delivered      never held by worker-b4",
                "  mcl_3       lead-b → w          abandoned    900ms  not delivered  busy ×3",
                "mcl_4         chief → lead-a      outstanding  -                     lead-a's task has no task_end",
                "(no call id)  ghost → lead-a      unknown      -                     ghost's trace not found; lead-a's task ended completed",
            ]
        );
    }

    fn formation_task(
        depth: usize,
        task_id: &str,
        from: ReceivedFrom,
        member: &str,
        ending: Option<(&str, u64)>,
        message: Option<&str>,
    ) -> FormationTask {
        FormationTask {
            depth,
            task_id: task_id.to_string(),
            from,
            member: member.to_string(),
            received_ms: 0,
            ending: ending.map(|(status, _)| status.to_string()),
            duration_ms: ending.map_or(0, |(_, duration_ms)| duration_ms),
            message: message.map(|sha| crate::formation_trace::StoredMessage {
                trace: PathBuf::from("/records/ses_w/trace.jsonl"),
                sha256: sha.to_string(),
            }),
        }
    }

    /// A task row reads `<task id>  <sender> → <member>  <status>  <duration>` with an empty
    /// delivery column, then the command that prints its message or `message not captured`; an
    /// outstanding task has no duration. A call made inside it sits a level deeper. The summary
    /// counts calls and tasks apart, the tasks by kind of sender in a fixed order.
    #[test]
    fn formation_task_rows_name_their_sender_and_their_message() {
        let sha = "3f2a9c1e0b7d".to_string() + &"0".repeat(52);
        let rows = [
            FormationRow::Task(formation_task(
                0,
                "tsk_op",
                ReceivedFrom::Operator,
                "lead",
                Some(("ok", 35_500)),
                Some(&sha),
            )),
            FormationRow::Call(formation_call(
                1,
                Some("mcl_1"),
                ("lead", "worker"),
                CallEnding::Ended {
                    status: "completed".to_string(),
                    duration_ms: 12_300,
                    delivered: true,
                },
                None,
            )),
            FormationRow::Task(formation_task(
                0,
                "tsk_alice",
                ReceivedFrom::Credential("alice".to_string()),
                "worker",
                Some(("failed", 4)),
                None,
            )),
            FormationRow::Task(formation_task(
                0,
                "tsk_pub",
                ReceivedFrom::Public,
                "worker",
                None,
                None,
            )),
            FormationRow::Task(formation_task(
                0,
                "tsk_old",
                ReceivedFrom::Unknown,
                "worker",
                Some(("ok", 1)),
                None,
            )),
            FormationRow::Task(formation_task(
                0,
                "tsk_op2",
                ReceivedFrom::Operator,
                "worker",
                Some(("ok", 2)),
                None,
            )),
        ];
        assert_eq!(
            formation_summary_lines(&rows),
            [
                "calls:      1",
                "tasks:      5 not from a member — operator 2, credential 1, public 1, unknown caller 1",
            ]
        );
        assert_eq!(
            formation_row_lines(&rows),
            [
                "tsk_op     operator → lead            ok           35.5s             message: mur trace show /records/ses_w/trace.jsonl --body 3f2a9c1e0b7d",
                "  mcl_1    lead → worker              completed    12.3s  delivered",
                "tsk_alice  credential alice → worker  failed       4ms               message not captured",
                "tsk_pub    public → worker            outstanding  -                 message not captured",
                "tsk_old    unknown caller → worker    ok           1ms               message not captured",
                "tsk_op2    operator → worker          ok           2ms               message not captured",
            ]
        );
        let tasks_only = &rows[2..3];
        assert_eq!(
            formation_summary_lines(tasks_only),
            ["tasks:      1 not from a member — credential 1"]
        );
        assert!(formation_summary_lines(&[]).is_empty());
    }

    /// The A2A section's `received:` line counts tasks by kind of sender, most first, and a line
    /// that names no sender is from an unknown caller.
    #[test]
    fn the_received_line_counts_tasks_by_kind_of_sender() {
        let member = || ReceivedFrom::Member("lead".to_string());
        assert_eq!(
            received_line(&[member(), ReceivedFrom::Operator, member()]),
            "received:   3 tasks — member 2, operator 1"
        );
        assert_eq!(
            received_line(&[ReceivedFrom::Public, ReceivedFrom::Operator]),
            "received:   2 tasks — operator 1, public 1"
        );
        assert_eq!(
            received_line(&[ReceivedFrom::Unknown]),
            "received:   1 task — unknown caller 1"
        );
        assert_eq!(received_line(&[]), "received:   0 tasks");
        let TraceEvent::A2aTaskReceived(legacy) =
            serde_json::from_str::<TraceEvent>(r#"{"event_type":"a2a_task_received"}"#).unwrap()
        else {
            panic!("a bare a2a_task_received line parses");
        };
        assert_eq!(legacy.sender(), ReceivedFrom::Unknown);
    }

    /// `mur trace steps` refuses a formation id before resolving any session, and points at
    /// `mur trace show` for it.
    #[test]
    fn trace_steps_refuses_a_formation_id_and_points_at_trace_show() {
        let id = "frm_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b";
        let error = run_trace_steps(
            Some(id.to_string()),
            Some(PathBuf::from("/nonexistent/workdir")),
            false,
        )
        .unwrap_err();
        assert_eq!(error.code, E_TRC_001);
        assert_eq!(
            error.message,
            "mur trace steps reads one session's trace; a formation id names several sessions — \
             `mur trace show frm_0192a5b3c4d57e6f8a9b0c1d2e3f4a5b` lists the formation's members \
             and calls"
        );
    }

    /// A `tool_call` line for the Tool calls tests. `extra` is spliced in verbatim, so it is
    /// `""` for a model call that names nothing beyond its `tool_call_id`.
    fn tool_call_line(
        turn: u32,
        tool: &str,
        tool_call_id: Option<&str>,
        status: &str,
        duration_ms: u64,
        extra: &str,
    ) -> String {
        let id = tool_call_id.map_or("null".to_string(), |id| format!(r#""{id}""#));
        format!(
            r#"{{"event_type":"tool_call","session_id":"ses_child","timestamp":1791000002000,"turn":{turn},"tool_name":"{tool}","tool_call_id":{id},"input":{{"n":{duration_ms}}},"input_bytes":8,"output_bytes":0,"duration_ms":{duration_ms},"status":"{status}"{extra}}}"#
        )
    }

    /// The `extra` of a code mode program's call inside the code mode call `repl` names.
    fn bus(repl: Option<&str>, refusal: Option<&str>) -> String {
        let repl = repl.map_or("null".to_string(), |id| format!(r#""{id}""#));
        let refusal = refusal.map_or(String::new(), |r| format!(r#","refusal":"{r}""#));
        format!(r#","origin":"code_mode","repl_call_id":{repl}{refusal}"#)
    }

    /// The Tool calls section's `count:` line and rows for a trace of `lines`.
    fn tool_calls_of(lines: &[String]) -> (String, Vec<String>) {
        let mut trace = format!("{UNENDED_START}\n");
        for line in lines {
            trace.push_str(line);
            trace.push('\n');
        }
        let (_dir, path) = trace_of(&trace);
        let (metrics, _) = load_metrics_for_show(&path).expect("the trace shows");
        (tool_call_count_line(&metrics), tool_call_rows(&metrics))
    }

    /// A trace without code mode calls prints the count from `session_end` and one line per
    /// turn, a turn without calls showing its decision.
    #[test]
    fn tool_calls_without_code_mode_print_as_they_always_did() {
        let (count, rows) = tool_calls_of(&[
            call_settings_line(0, None, "tool_use", ""),
            tool_call_line(0, "read", Some("toolu_1"), "ok", 12, ""),
            tool_call_line(0, "write", None, "error", 1500, ""),
            call_settings_line(1, None, "end_turn", ""),
            r#"{"event_type":"session_end","session_id":"ses_child","timestamp":1791000005000,"total_turns":2,"total_input_tokens":20,"total_output_tokens":10,"total_tool_calls":2,"total_shell_calls":0,"duration_ms":5000,"exit_status":"completed"}"#.to_string(),
        ]);
        assert_eq!(count, "count:      2  (1 ok, 1 error)  success 50.0%");
        assert_eq!(
            rows,
            [
                r#"  turn 0  read 12ms ✓  {"n":12}  write 1.5s ✗  {"n":1500}"#,
                "  turn 1  end_turn",
            ]
        );
    }

    /// A code mode program's calls leave the turn line and follow it, under the code mode call
    /// they ran in: grouped in turn-line order, in file order within a group, even though each
    /// code mode call's own record comes after its program's calls.
    #[test]
    fn code_mode_calls_nest_under_the_code_mode_call_they_ran_in() {
        let (count, rows) = tool_calls_of(&[
            call_settings_line(0, None, "tool_use", ""),
            tool_call_line(0, "read", None, "ok", 1, &bus(Some("toolu_b"), None)),
            tool_call_line(0, "grep", None, "ok", 2, &bus(Some("toolu_a"), None)),
            tool_call_line(0, "list", None, "error", 3, &bus(Some("toolu_a"), None)),
            tool_call_line(0, "run_code", Some("toolu_a"), "ok", 40, ""),
            tool_call_line(0, "run_code", Some("toolu_b"), "ok", 50, ""),
            call_settings_line(1, None, "end_turn", ""),
        ]);
        assert_eq!(
            count,
            "count:      5  (4 ok, 1 error)  success 80.0%  code mode: 3"
        );
        assert_eq!(
            rows,
            [
                r#"  turn 0  run_code 40ms ✓  {"n":40}  run_code 50ms ✓  {"n":50}"#,
                r#"      ↳ grep 2ms ✓  {"n":2}"#,
                r#"      ↳ list 3ms ✗  {"n":3}"#,
                r#"      ↳ read 1ms ✓  {"n":1}"#,
                "  turn 1  end_turn",
            ]
        );
    }

    /// A refused call carries its refusal after the call.
    #[test]
    fn a_refused_code_mode_call_names_its_refusal() {
        let (_, rows) = tool_calls_of(&[
            tool_call_line(
                0,
                "write",
                None,
                "error",
                0,
                &bus(Some("toolu_a"), Some("capabilities.filesystem.read_only")),
            ),
            tool_call_line(0, "run_code", Some("toolu_a"), "ok", 40, ""),
        ]);
        assert_eq!(
            rows,
            [
                r#"  turn 0  run_code 40ms ✓  {"n":40}"#,
                r#"      ↳ write 0ms ✗  {"n":0}  refused: capabilities.filesystem.read_only"#,
            ]
        );
    }

    /// A call naming a code mode call no `tool_call` of its turn names, or naming none, is
    /// printed after the turn's nested calls; a code mode call of another turn does not match.
    #[test]
    fn code_mode_calls_outside_the_trace_print_after_the_nested_ones() {
        let (count, rows) = tool_calls_of(&[
            tool_call_line(0, "run_code", Some("toolu_a"), "ok", 40, ""),
            tool_call_line(1, "read", None, "ok", 1, &bus(Some("toolu_gone"), None)),
            tool_call_line(
                1,
                "grep",
                None,
                "error",
                2,
                &bus(None, Some("not-answered")),
            ),
            tool_call_line(1, "list", None, "ok", 3, &bus(Some("toolu_b"), None)),
            tool_call_line(1, "stat", None, "ok", 4, &bus(Some("toolu_a"), None)),
            tool_call_line(1, "run_code", Some("toolu_b"), "ok", 50, ""),
        ]);
        assert_eq!(
            count,
            "count:      6  (5 ok, 1 error)  success 83.3%  code mode: 4"
        );
        assert_eq!(
            rows,
            [
                r#"  turn 0  run_code 40ms ✓  {"n":40}"#,
                r#"  turn 1  run_code 50ms ✓  {"n":50}"#,
                r#"      ↳ list 3ms ✓  {"n":3}"#,
                r#"      ↳ (code mode, call not in trace) read 1ms ✓  {"n":1}"#,
                r#"      ↳ (code mode, call not in trace) grep 2ms ✗  {"n":2}  refused: not-answered"#,
                r#"      ↳ (code mode, call not in trace) stat 4ms ✓  {"n":4}"#,
            ]
        );
    }

    /// `origin` other than `code_mode` leaves a call on its turn line.
    #[test]
    fn only_a_code_mode_origin_moves_a_call_off_the_turn_line() {
        let (count, rows) = tool_calls_of(&[tool_call_line(
            0,
            "read",
            Some("toolu_a"),
            "ok",
            1,
            r#","origin":"something_else""#,
        )]);
        assert_eq!(count, "count:      1  (1 ok, 0 error)  success 100.0%");
        assert_eq!(rows, [r#"  turn 0  read 1ms ✓  {"n":1}"#]);
    }
}
