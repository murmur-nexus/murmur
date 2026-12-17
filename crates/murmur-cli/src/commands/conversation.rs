//! `mur conversation`: what the record store holds, and what an operator can take out of it.
//!
//! A conversation record is the agent's memory — durable and outside every workdir. `ls` is what
//! makes a store an operator can reason about; `rm` and `truncate` are what makes one they can
//! act on. `show` reads one context whole, harness session included, so a program never reads
//! the store by path. `rm` and `truncate` are also the only way to reclaim a record no capsule
//! owns: automatic retention skips a record whose header line names no capsule, so an abandoned
//! conversation is reachable here and nowhere else.

use std::path::PathBuf;

use capsule_runtime::{
    find_context_dirs, list_records, locate_message, manifest_record_store, plan_store_removal,
    read_context_dir, remove_planned, remove_record, running, truncate_record,
    validate_record_store, ContextContents, MessageStatus, RecordFault, RecordSummary, StorePlan,
    TruncationError, TruncationMarker,
};
use clap::Subcommand;
use murmur_artifact::{
    read_runtime_manifest_text, resolve_manifest_path, RuntimeManifest, MANIFEST_FILENAME,
};
use serde_json::{json, Value};

use crate::commands::runtime_manifest_error_to_cli;
use crate::error::{
    CliError, E_CNV_001, E_CNV_002, E_CNV_003, E_CNV_004, E_CNV_005, E_CNV_006, E_CNV_007, E_IO_003,
};

#[derive(Debug, Subcommand)]
pub(crate) enum ConversationCommand {
    /// List conversation records: message count, size, last touched, truncation state
    Ls {
        /// Limit to one record store (the directory under ~/.murmur/conversations/)
        #[arg(long, value_name = "NAME")]
        record: Option<String>,
        /// Report where one message id stands: present, truncated, or unknown
        #[arg(long, value_name = "MSG-ID")]
        message: Option<String>,
        /// Print the same values as JSON
        #[arg(long)]
        json: bool,
    },
    /// Print one context: its record header, every message, and its harness session
    Show {
        /// Context id: the directory under a record store
        context_id: String,
        /// The record store to read, when the context id appears under more than one
        #[arg(long, value_name = "NAME")]
        record: Option<String>,
        /// Print one JSON object, the stable interface documented under mur conversation show
        #[arg(long)]
        json: bool,
    },
    /// Remove one context's record directory, whole, or with --all every conversation of one
    /// capsule
    Rm {
        /// Context id: the directory under a record store
        #[arg(required_unless_present = "all", conflicts_with = "all")]
        context_id: Option<String>,
        /// Remove every conversation of the capsule this folder, --manifest or --record names,
        /// keeping those another capsule's header claims
        #[arg(long)]
        all: bool,
        /// Remove without asking
        // The conflict is stated too: clap waives a `requires` whose target conflicts with a
        // present argument.
        #[arg(long, requires = "all", conflicts_with = "context_id")]
        yes: bool,
        /// The record store to act on. Overrides the one the capsule's manifest names
        #[arg(long, value_name = "NAME")]
        record: Option<String>,
        /// The capsule's murmur.yaml, or a folder holding one; ./murmur.yaml when omitted
        #[arg(long, value_name = "PATH")]
        manifest: Option<PathBuf>,
    },
    /// Drop the oldest messages from a record, keeping the newest N
    Truncate {
        /// Context id: the directory under a record store
        context_id: String,
        /// Messages to keep. Must be at least 1 — truncating to nothing is `rm`.
        #[arg(long, value_name = "N")]
        keep: u32,
        /// The record store to act on. Overrides the one the capsule's manifest names
        #[arg(long, value_name = "NAME")]
        record: Option<String>,
        /// The capsule's murmur.yaml, or a folder holding one; ./murmur.yaml when omitted
        #[arg(long, value_name = "PATH")]
        manifest: Option<PathBuf>,
    },
}

/// The capsule a `rm` or `truncate` acts for, and the one record store it acts on.
#[derive(Debug)]
struct Scope {
    /// The manifest's `name:`; the store name when no manifest is in effect.
    owner: String,
    store: String,
    /// The manifest in effect, when there is one.
    manifest: Option<PathBuf>,
    /// Whether `--record` named the store.
    store_from_flag: bool,
}

/// The capsule and store `manifest` (else `./murmur.yaml`, never a parent's) and `record` name,
/// or `None` when neither a manifest nor `--record` is in effect.
///
/// Decided before anything under `~/.murmur/conversations/` is read. A manifest that cannot be
/// read or parsed is refused as `mur run` refuses it, never passed over for a search of every
/// store; its `${VAR}` references are not resolved, so pruning needs no provider key.
fn resolve_scope(
    manifest: Option<PathBuf>,
    record: Option<String>,
) -> Result<Option<Scope>, CliError> {
    let manifest = match manifest {
        Some(given) if given.is_dir() => Some(resolve_manifest_path(&given)),
        Some(given) => Some(given),
        None => {
            let here = PathBuf::from(MANIFEST_FILENAME);
            // A link to nothing is still a manifest here: it is refused by the read below.
            here.symlink_metadata().is_ok().then_some(here)
        }
    };
    let scope = match manifest {
        Some(path) => {
            let text = read_runtime_manifest_text(&path).map_err(runtime_manifest_error_to_cli)?;
            let parsed = RuntimeManifest::from_yaml_str_without_secrets(&text)
                .map_err(runtime_manifest_error_to_cli)?;
            let store_from_flag = record.is_some();
            let store = record
                .unwrap_or_else(|| manifest_record_store(parsed.context.as_ref(), &parsed.name));
            Scope {
                owner: parsed.name,
                store,
                manifest: Some(std::path::absolute(&path).unwrap_or(path)),
                store_from_flag,
            }
        }
        None => match record {
            Some(store) => Scope {
                owner: store.clone(),
                store,
                manifest: None,
                store_from_flag: true,
            },
            None => return Ok(None),
        },
    };
    validate_record_store(&scope.store)?;
    Ok(Some(scope))
}

// ── ls ────────────────────────────────────────────────────────────────────────

pub(crate) fn run_conversation_ls(
    record: Option<String>,
    message: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    if let Some(message_id) = message {
        return report_message(&message_id, json);
    }

    let mut summaries = list_records().map_err(|reason| CliError::new(E_IO_003, reason))?;
    if let Some(ref record) = record {
        summaries.retain(|summary| &summary.record == record);
    }

    if json {
        let rows: Vec<_> = summaries.iter().map(summary_json).collect();
        capsule_runtime::report_println!("{}", serde_json::Value::Array(rows));
        return Ok(());
    }

    if summaries.is_empty() {
        match record {
            Some(record) => capsule_runtime::report_println!(
                "No conversation records under record store '{record}'."
            ),
            None => capsule_runtime::report_println!("No conversation records."),
        }
        return Ok(());
    }

    capsule_runtime::report_println!(
        "{:<24} {:<28} {:>8} {:>10}  {:<20} TRUNCATED",
        "RECORD",
        "CONTEXT",
        "MESSAGES",
        "SIZE",
        "LAST TOUCHED"
    );
    for summary in &summaries {
        capsule_runtime::report_println!(
            "{:<24} {:<28} {:>8} {:>10}  {:<20} {}",
            summary.record,
            summary.context_id,
            summary.messages,
            fmt_bytes(summary.bytes),
            summary
                .last_touched_ms
                .map(fmt_timestamp)
                .unwrap_or_else(|| "-".to_string()),
            summary
                .truncation
                .as_ref()
                .map(|marker| format!("{} dropped", marker.dropped))
                .unwrap_or_else(|| "-".to_string()),
        );
    }
    Ok(())
}

/// `ls --message`: the three answers, and why the middle one exists.
///
/// An artifact that stored `source_id: msg_X` and now finds nothing must be told the record was
/// trimmed, not that its reference was never real — a dangling reference that reads as corruption
/// is not acceptable, and unbounded growth is worse than a dangling reference.
fn report_message(message_id: &str, json: bool) -> Result<(), CliError> {
    let found = locate_message(message_id).map_err(|reason| CliError::new(E_IO_003, reason))?;

    if json {
        let rows: Vec<_> = found
            .iter()
            .map(|location| {
                let mut row = json!({
                    "record": location.record,
                    "context_id": location.context_id,
                    "path": location.path.display().to_string(),
                });
                match &location.status {
                    MessageStatus::Present { position, total } => {
                        row["status"] = json!("present");
                        row["position"] = json!(position);
                        row["total"] = json!(total);
                    }
                    MessageStatus::Truncated {
                        dropped,
                        oldest_surviving_id,
                    } => {
                        row["status"] = json!("truncated");
                        row["dropped"] = json!(dropped);
                        row["oldest_surviving_id"] = json!(oldest_surviving_id);
                    }
                    MessageStatus::Unknown => row["status"] = json!("unknown"),
                }
                row
            })
            .collect();
        capsule_runtime::report_println!(
            "{}",
            json!({"message_id": message_id, "locations": rows,
                   "status": if found.is_empty() { "unknown" } else { "found" }})
        );
        return Ok(());
    }

    if found.is_empty() {
        capsule_runtime::report_println!("unknown: {message_id} is in no record on this host");
        return Ok(());
    }
    for location in &found {
        match &location.status {
            MessageStatus::Present { position, total } => capsule_runtime::report_println!(
                "present:   {message_id} is message {position} of {total} in {}/{}",
                location.record,
                location.context_id
            ),
            MessageStatus::Truncated {
                dropped,
                oldest_surviving_id,
            } => capsule_runtime::report_println!(
                "truncated: {message_id} was dropped from {}/{} ({dropped} messages dropped; \
                 oldest surviving is {oldest_surviving_id})",
                location.record,
                location.context_id
            ),
            MessageStatus::Unknown => {}
        }
    }
    Ok(())
}

// ── show ──────────────────────────────────────────────────────────────────────

/// `mur conversation show --json`: a stable interface. Keys keep their names, types and meanings
/// and serialize in declaration order; a key may be added, never removed or renamed. A key with no
/// value is `null`, never omitted.
#[derive(Debug, serde::Serialize)]
struct ShownContext {
    /// The record store the context was found in.
    record: String,
    context_id: String,
    /// The context directory, absolute.
    dir: String,
    header: Option<ShownHeader>,
    /// Every message line of `conversation.jsonl`, oldest first, every key kept.
    messages: Vec<Value>,
    harness_session: Option<ShownHarnessSession>,
}

/// The record header, without its `type`.
#[derive(Debug, serde::Serialize)]
struct ShownHeader {
    capsule: String,
    created_ms: u64,
    truncated: Option<TruncationMarker>,
}

/// The harness session entry, without its `type`.
#[derive(Debug, serde::Serialize)]
struct ShownHarnessSession {
    session_id: String,
    harness: String,
    driver: String,
    created_ms: u64,
    updated_ms: u64,
}

/// Print the one context `context_id` names: its record header, every message and its harness
/// session, as a short summary or, with `json`, as one [`ShownContext`].
///
/// A context is found in every record store, `--record` narrowing the search, and counts when its
/// directory holds `conversation.jsonl`, `harness-session.json` or both, so a context on
/// `inference.transport: process` is found too. No manifest is read. Absence and ambiguity are
/// refused as `rm` refuses them; a `HOME` that cannot locate the store and a `conversation.jsonl`
/// that cannot be read are `E-IO-003`. Every failure prints nothing on stdout. Reads only.
pub(crate) fn run_conversation_show(
    context_id: &str,
    record: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let found = find_context_dirs(context_id).map_err(|reason| CliError::new(E_IO_003, reason))?;
    let target = one_context(context_id, record.as_deref(), found, |dir| &dir.record)?;
    let ContextContents {
        header,
        messages,
        harness_session,
    } = read_context_dir(&target.path).map_err(|reason| CliError::new(E_IO_003, reason))?;
    let shown = ShownContext {
        record: target.record,
        context_id: target.context_id,
        dir: target.path.display().to_string(),
        header: header.map(|header| ShownHeader {
            capsule: header.capsule,
            created_ms: header.created_ms,
            truncated: header.truncated,
        }),
        messages,
        harness_session: harness_session.map(|entry| ShownHarnessSession {
            session_id: entry.session_id,
            harness: entry.harness,
            driver: entry.driver,
            created_ms: entry.created_ms,
            updated_ms: entry.updated_ms,
        }),
    };

    if json {
        capsule_runtime::report_println!(
            "{}",
            serde_json::to_string_pretty(&shown).expect("a JSON value always serializes")
        );
        return Ok(());
    }

    capsule_runtime::report_println!("record:   {}", shown.record);
    capsule_runtime::report_println!("context:  {}", shown.context_id);
    capsule_runtime::report_println!("messages: {}", shown.messages.len());
    if let Some(session) = &shown.harness_session {
        capsule_runtime::report_println!(
            "harness session: {} ({}, {})",
            session.session_id,
            session.harness,
            session.driver
        );
    }
    for (index, message) in shown.messages.iter().enumerate() {
        capsule_runtime::report_println!(
            "{:>4}  {:<10} {}",
            index + 1,
            message.get("role").and_then(Value::as_str).unwrap_or("-"),
            first_line(message)
        );
    }
    Ok(())
}

/// The first line of a message's text, or `[<type>]` of its first content block when no block
/// carries text, as for a tool result.
fn first_line(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.lines().next().unwrap_or("").to_string(),
        Some(Value::Array(blocks)) => {
            match blocks
                .iter()
                .find_map(|block| block.get("text").and_then(Value::as_str))
            {
                Some(text) => text.lines().next().unwrap_or("").to_string(),
                None => blocks
                    .first()
                    .and_then(|block| block.get("type"))
                    .and_then(Value::as_str)
                    .map(|kind| format!("[{kind}]"))
                    .unwrap_or_default(),
            }
        }
        _ => String::new(),
    }
}

// ── rm ────────────────────────────────────────────────────────────────────────

pub(crate) fn run_conversation_rm(
    context_id: Option<String>,
    all: bool,
    yes: bool,
    record: Option<String>,
    manifest: Option<PathBuf>,
) -> Result<(), CliError> {
    let scope = resolve_scope(manifest, record)?;
    let Some(context_id) = context_id.filter(|_| !all) else {
        return remove_all(scope, yes);
    };
    let target = match &scope {
        Some(scope) => context_in_scope(&context_id, scope)?,
        None => resolve_context(&context_id, None)?,
    };
    let removed = remove_record(&target.record, &target.context_id)
        .map_err(|reason| CliError::new(E_IO_003, reason))?;
    capsule_runtime::report_println!(
        "removed {} ({} messages)",
        removed.path.display(),
        removed.messages
    );
    Ok(())
}

/// `rm --all`: every conversation of one capsule, from the one store its scope names.
///
/// Nothing is removed before the running check and the confirmation pass, and nothing but
/// counts, sizes and names is printed: a conversation's content never reaches the terminal.
fn remove_all(scope: Option<Scope>, yes: bool) -> Result<(), CliError> {
    let Some(scope) = scope else {
        return Err(CliError::with_hint(
            E_CNV_005,
            "mur conversation rm --all names no capsule: there is no murmur.yaml in the current \
             directory and neither --manifest nor --record was given",
            "run it in the capsule's folder, or pass --manifest <PATH> or --record <NAME>",
        ));
    };
    refuse_while_running(&scope)?;

    let plan = plan_store_removal(&scope.store, &scope.owner)
        .map_err(|reason| CliError::new(E_IO_003, reason))?;
    let kept = |plan: &StorePlan| {
        if !plan.keep.is_empty() {
            capsule_runtime::report_println!(
                "keeping {} conversations owned by another capsule: {}",
                plan.keep.len(),
                plan.kept_owners().join(", ")
            );
        }
    };
    if plan.remove.is_empty() {
        capsule_runtime::report_println!(
            "no conversations to remove in record store '{}'",
            plan.record
        );
        kept(&plan);
        return Ok(());
    }
    capsule_runtime::report_println!(
        "record store '{}' ({}): {} conversations, {}",
        plan.record,
        plan.path.display(),
        plan.remove.len(),
        fmt_bytes(plan.remove_bytes())
    );
    kept(&plan);

    if !yes {
        if !confirmed(plan.remove.len())? {
            return Err(CliError::with_hint(
                E_CNV_007,
                format!(
                    "removing {} conversations from record store '{}' was not confirmed; nothing \
                     was removed",
                    plan.remove.len(),
                    plan.record
                ),
                "--yes skips the question",
            ));
        }
        // The question waits for as long as the operator does; a session may have started.
        refuse_while_running(&scope)?;
    }

    let removal = remove_planned(&plan);
    capsule_runtime::report_println!(
        "removed {} conversations ({}) from record store '{}'",
        removal.removed,
        fmt_bytes(removal.bytes),
        plan.record
    );
    if !plan.keep.is_empty() {
        capsule_runtime::report_println!(
            "kept {} conversations owned by another capsule",
            plan.keep.len()
        );
    }
    match removal.failure {
        Some(reason) => Err(CliError::new(
            E_IO_003,
            format!("could not remove a context directory: {reason}"),
        )),
        None => Ok(()),
    }
}

/// `E-CNV-006` when a live session belongs to the scope's capsule, or to a capsule named like its
/// store: either may be appending to a record about to go.
fn refuse_while_running(scope: &Scope) -> Result<(), CliError> {
    let scan = running::running_dir_location()
        .and_then(|dir| running::scan(&dir))
        .map_err(|reason| crate::live_address::records_unreadable(&reason))?;
    let live = scan.records.iter().find(|record| {
        (record.capsule_name == scope.owner || record.capsule_name == scope.store)
            && running::process_state(record).is_running()
    });
    match live {
        Some(record) => Err(CliError::with_hint(
            E_CNV_006,
            format!(
                "capsule '{}' is running as session {} (pid {}) and may write to record store \
                 '{}'; nothing was removed",
                record.capsule_name, record.session_id, record.pid, scope.store
            ),
            format!("`mur stop {}` first", record.session_id),
        )),
        None => Ok(()),
    }
}

/// Ask on stderr and read one line of stdin, terminal or not: `y` or `yes` in any case confirms;
/// anything else, an empty line and end of input decline.
fn confirmed(count: usize) -> Result<bool, CliError> {
    use std::io::IsTerminal;
    capsule_runtime::report_eprint!("remove {count} conversations? [y/N] ");
    let mut answer = String::new();
    let stdin = std::io::stdin();
    stdin
        .read_line(&mut answer)
        .map_err(|error| CliError::new(E_IO_003, format!("could not read the answer: {error}")))?;
    // A terminal echoes the answer and its newline; piped input echoes nothing.
    if !stdin.is_terminal() {
        capsule_runtime::report_eprintln!();
    }
    let answer = answer.trim().to_ascii_lowercase();
    Ok(answer == "y" || answer == "yes")
}

// ── truncate ──────────────────────────────────────────────────────────────────

/// The `E-CNV-004` refusal of a `--keep` whose kept messages fail the record check, naming the
/// first fault.
fn truncation_refusal(keep: u32, faults: &[RecordFault]) -> CliError {
    let (check, index, tool_call) = faults.first().map_or(("none", 0, "none"), |fault| {
        (
            fault.check.as_str(),
            fault.index,
            fault.tool_call_id.as_deref().unwrap_or("none"),
        )
    });
    CliError::with_hint(
        E_CNV_004,
        format!(
            "keeping the newest {keep} messages would leave {check} at index {index} (tool call \
             {tool_call})"
        ),
        "nothing was changed; a --keep that starts the kept messages at a turn boundary avoids it",
    )
}

pub(crate) fn run_conversation_truncate(
    context_id: &str,
    keep: u32,
    record: Option<String>,
    manifest: Option<PathBuf>,
) -> Result<(), CliError> {
    if keep == 0 {
        return Err(CliError::with_hint(
            E_CNV_003,
            "--keep must be at least 1",
            format!("truncating a record to nothing is `mur conversation rm {context_id}`"),
        ));
    }
    let scope = resolve_scope(manifest, record)?;
    let target = match &scope {
        Some(scope) => context_in_scope(context_id, scope)?,
        None => resolve_context(context_id, None)?,
    };
    // A header names the capsule, never the store: a manifest in effect adopts a headerless
    // record under its `name:`, and without one the store's name is all there is.
    let owner = scope
        .as_ref()
        .map_or(target.record.as_str(), |scope| scope.owner.as_str());
    let outcome = truncate_record(&target.path, keep, owner).map_err(|error| match error {
        TruncationError::RecordCheck { faults, .. } => truncation_refusal(keep, &faults),
        TruncationError::Io(reason) => CliError::new(E_IO_003, reason),
    })?;
    if outcome.dropped == 0 {
        capsule_runtime::report_println!(
            "{} already holds {} messages; nothing dropped",
            target.path.display(),
            outcome.kept
        );
        return Ok(());
    }
    capsule_runtime::report_println!(
        "dropped {} messages from {} ({} kept; oldest surviving is {})",
        outcome.dropped,
        target.path.display(),
        outcome.kept,
        outcome.oldest_surviving_id
    );
    if outcome.blobs_removed > 0 {
        capsule_runtime::report_println!(
            "removed {} image blobs no kept message names",
            outcome.blobs_removed
        );
    }
    Ok(())
}

// ── Resolution ────────────────────────────────────────────────────────────────

/// The record `context_id` names in the scope's one store, `E-CNV-001` naming that store when it
/// holds none. `E-CNV-002` cannot occur: no other store is looked in.
fn context_in_scope(context_id: &str, scope: &Scope) -> Result<RecordSummary, CliError> {
    let found = resolve_context(context_id, Some(&scope.store));
    match (found, &scope.manifest) {
        (Err(error), Some(manifest)) if error.code == E_CNV_001 && !scope.store_from_flag => {
            Err(CliError::with_hint(
                E_CNV_001,
                error.message,
                format!(
                    "record store '{}' is the one {} names; --record <NAME> acts on another",
                    scope.store,
                    manifest.display()
                ),
            ))
        }
        (found, _) => found,
    }
}

/// The one record a `<context-id>` names, refusing ambiguity and absence by name.
fn resolve_context(context_id: &str, record: Option<&str>) -> Result<RecordSummary, CliError> {
    let summaries = list_records().map_err(|reason| CliError::new(E_IO_003, reason))?;
    let named = summaries
        .into_iter()
        .filter(|summary| summary.context_id == context_id)
        .collect();
    one_context(context_id, record, named, |summary| &summary.record)
}

/// The one of `found` — the contexts named `context_id`, as `store` names each one's record
/// store — that lies in `record` when given, refusing ambiguity and absence by name.
///
/// A context id is unique inside a record store and nowhere else: two capsules can be handed the
/// same id, and `--record` is how an operator says which one they mean. Guessing between them
/// would read, delete or rewrite the wrong conversation.
fn one_context<T>(
    context_id: &str,
    record: Option<&str>,
    found: Vec<T>,
    store: impl Fn(&T) -> &str,
) -> Result<T, CliError> {
    let mut matches: Vec<T> = found
        .into_iter()
        .filter(|context| record.is_none_or(|name| store(context) == name))
        .collect();

    match matches.len() {
        0 => {
            Err(CliError::with_hint(
                E_CNV_001,
                match record {
                    Some(record) => format!(
                        "no context '{context_id}' under record store '{record}' \
                     in ~/.murmur/conversations/"
                    ),
                    None => {
                        format!("no context '{context_id}' in any record under ~/.murmur/conversations/")
                    }
                },
                "`mur conversation ls` lists every record and context on this host",
            ))
        }
        1 => Ok(matches.remove(0)),
        _ => {
            let stores: Vec<&str> = matches.iter().map(&store).collect();
            Err(CliError::with_hint(
                E_CNV_002,
                format!(
                    "context '{context_id}' is present under {} record stores: {}",
                    stores.len(),
                    stores.join(", ")
                ),
                format!(
                    "pass --record <NAME> to say which one, e.g. --record {}",
                    stores[0]
                ),
            ))
        }
    }
}

// ── Formatting ────────────────────────────────────────────────────────────────

fn summary_json(summary: &RecordSummary) -> serde_json::Value {
    json!({
        "record": summary.record,
        "context_id": summary.context_id,
        "path": summary.path.display().to_string(),
        "messages": summary.messages,
        "bytes": summary.bytes,
        "last_touched_ms": summary.last_touched_ms,
        "capsule": summary.capsule,
        "truncated": summary.truncation.as_ref().map(|marker| json!({
            "dropped": marker.dropped,
            "oldest_surviving_id": marker.oldest_surviving_id,
            "last_dropped_id": marker.last_dropped_id,
            "at_ms": marker.at_ms,
        })),
    })
}

fn fmt_bytes(bytes: u64) -> String {
    match bytes {
        b if b < 1024 => format!("{b} B"),
        b if b < 1024 * 1024 => format!("{:.1} KiB", b as f64 / 1024.0),
        b => format!("{:.1} MiB", b as f64 / (1024.0 * 1024.0)),
    }
}

/// A millisecond timestamp as `YYYY-MM-DD HH:MM:SS` in UTC.
///
/// Written out rather than taken from a date crate: this is the only place in `mur` that formats
/// a wall-clock time, and a dependency for one column is a dependency the whole binary carries.
fn fmt_timestamp(ms: u64) -> String {
    let secs = (ms / 1000) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's `civil_from_days`: days since 1970-01-01 to a proleptic Gregorian date.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The refusal names the first fault's rule, position and tool call, and says nothing
    /// changed.
    #[test]
    fn a_record_check_refusal_names_the_first_fault() {
        let fault = |tool_call_id: Option<&str>| RecordFault {
            check: capsule_runtime::RecordCheck::OrphanedToolResult,
            index: 0,
            message_id: Some("msg_3".to_string()),
            tool_call_id: tool_call_id.map(str::to_string),
            detail: "d".to_string(),
        };
        let error = truncation_refusal(2, &[fault(Some("c1")), fault(None)]);
        assert_eq!(error.code, E_CNV_004);
        assert_eq!(
            error.message,
            "keeping the newest 2 messages would leave orphaned_tool_result at index 0 (tool call c1)"
        );
        assert_eq!(
            error.hint.as_deref(),
            Some("nothing was changed; a --keep that starts the kept messages at a turn boundary avoids it")
        );
        assert!(truncation_refusal(2, &[fault(None)])
            .message
            .ends_with("(tool call none)"));
    }

    #[test]
    fn fmt_timestamp_reads_as_utc_wall_clock() {
        assert_eq!(fmt_timestamp(0), "1970-01-01 00:00:00");
        assert_eq!(fmt_timestamp(1_756_400_000_000), "2025-08-28 16:53:20");
    }

    #[test]
    fn fmt_bytes_scales_at_the_binary_boundaries() {
        assert_eq!(fmt_bytes(0), "0 B");
        assert_eq!(fmt_bytes(1023), "1023 B");
        assert_eq!(fmt_bytes(1024), "1.0 KiB");
        assert_eq!(fmt_bytes(1024 * 1024), "1.0 MiB");
    }
}
