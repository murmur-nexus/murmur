//! The `[Capsule]` block an agent session's system prompt opens with, and the parts of it a
//! manifest's `context.capsule_block.omit` leaves out.
//!
//! [`capsule_block_lines`] is the one place the block's lines are built. Both transports render
//! from it (`agent::build_augmented_system_prompt` for `transport: http`,
//! `agent::process::build_process_system_prompt` for `transport: process`) and
//! `session_start.capsule_block` is derived from it ([`CapsuleBlockRecord`]), so the record names
//! exactly the parts the model received.
//!
//! The two trust notices may be left out only by a capsule with no input path that can carry
//! untrusted content: [`untrusted_input_reasons`] lists the paths a capsule has, and
//! [`check_trust_notices`] refuses a manifest that omits a notice while any remain.

use murmur_artifact::{CapsuleBlockPart, TaskAcceptance};
use serde::Serialize;

use crate::{
    agent::{runtime_files_line, UNTRUSTED_CONTENT_NOTICE},
    capsule_facts::CapsuleFacts,
    errors::RuntimeError,
    murmur_md::{self, MURMUR_MD_TRUST_NOTICE},
};

/// The lines only the `transport: http` block carries, before the fact lines: the capsule's name
/// and version, and a formation member's roster name.
#[derive(Debug, Clone, Copy)]
pub(crate) struct HttpHeader<'a> {
    pub(crate) name: &'a str,
    pub(crate) version: &'a str,
    /// The roster name of a formation member; `None` for every other session.
    pub(crate) member: Option<&'a str>,
}

/// Every line of the block that is not in `omit`, in prompt order, each with the part it renders,
/// with no trailing newline on any line.
///
/// `header` is `Some` on `transport: http`, which opens with `Name:`, `Version:` and, for a
/// formation member, `Formation member:`; `None` on `transport: process`, whose prompt starts at
/// `Work folder:`. `Runtime files:` is present only when [`runtime_files_line`] renders one.
///
/// A pure function of manifest-fixed values, so it is the same on every launch of one manifest:
/// the block is the head of the prompt, and providers match their cache on an exact prefix.
pub(crate) fn capsule_block_lines(
    header: Option<HttpHeader<'_>>,
    facts: &CapsuleFacts,
    manifest_file: Option<&str>,
    omit: &[CapsuleBlockPart],
) -> Vec<(CapsuleBlockPart, String)> {
    let mut lines = Vec::with_capacity(CapsuleBlockPart::ALL.len());
    if let Some(header) = header {
        lines.push((CapsuleBlockPart::Name, format!("Name: {}", header.name)));
        lines.push((
            CapsuleBlockPart::Version,
            format!("Version: {}", header.version),
        ));
        if let Some(member) = header.member {
            lines.push((
                CapsuleBlockPart::FormationMember,
                murmur_md::formation_member_line(member),
            ));
        }
    }
    let except = if facts.read_only_paths.is_empty() {
        String::new()
    } else {
        format!(", except: {} (read-only)", facts.read_only_paths.join(", "))
    };
    lines.push((
        CapsuleBlockPart::WorkFolder,
        format!("Work folder: ./ (your current directory). You may write anywhere in it{except}."),
    ));
    if let Some(lead) = &facts.lead_folder {
        lines.push((
            CapsuleBlockPart::WorkFolder,
            murmur_md::lead_folder_line(lead),
        ));
    }
    lines.push((
        CapsuleBlockPart::Network,
        format!("Network allowlist: {}", facts.network_allowlist()),
    ));
    lines.push((
        CapsuleBlockPart::Limits,
        format!("Limits: {}", facts.limits_sentence()),
    ));
    if let Some(line) = runtime_files_line(facts, manifest_file) {
        lines.push((CapsuleBlockPart::RuntimeFiles, line));
    }
    lines.push((
        CapsuleBlockPart::MurmurMdNotice,
        MURMUR_MD_TRUST_NOTICE.to_string(),
    ));
    lines.push((
        CapsuleBlockPart::UntrustedContentNotice,
        UNTRUSTED_CONTENT_NOTICE.to_string(),
    ));
    lines.retain(|(part, _)| !omit.contains(part));
    lines
}

/// `session_start.capsule_block`: whether the block was the standard one, the parts the model
/// received in prompt order, and the parts the manifest omitted in [`CapsuleBlockPart::ALL`]
/// order. `standard` is `omitted` being empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct CapsuleBlockRecord {
    pub(crate) standard: bool,
    pub(crate) received: Vec<&'static str>,
    pub(crate) omitted: Vec<&'static str>,
}

impl CapsuleBlockRecord {
    /// The record of a session whose block is `lines`, as [`capsule_block_lines`] built them with
    /// `omit`.
    pub(crate) fn new(lines: &[(CapsuleBlockPart, String)], omit: &[CapsuleBlockPart]) -> Self {
        let mut omitted = omit.to_vec();
        omitted.sort();
        omitted.dedup();
        Self {
            standard: omitted.is_empty(),
            // The lead work folder line is a second line of the work folder part.
            received: {
                let mut received: Vec<&'static str> =
                    lines.iter().map(|(part, _)| part.wire_name()).collect();
                received.dedup();
                received
            },
            omitted: omitted.iter().map(|part| part.wire_name()).collect(),
        }
    }
}

/// What staging knows about the ways content the operator did not write can reach a session's
/// model, read by [`untrusted_input_reasons`]. Each field is one clause.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UntrustedInputFacts {
    /// `inference.transport` is `process`.
    pub(crate) process_transport: bool,
    /// The names in the tool array the first model call sends, in its order.
    pub(crate) tools: Vec<String>,
    /// The names of the declared `runtime: hook` artifacts, in declaration order.
    pub(crate) hooks: Vec<String>,
    /// `capabilities.network.allow` is not empty.
    pub(crate) network_allow: bool,
    /// `capabilities.peer_fetch` names a peer.
    pub(crate) peer_fetch: bool,
    /// The resolved `lifecycle.task_acceptance`.
    pub(crate) task_acceptance: TaskAcceptance,
    /// `lifecycle.done_check` is declared.
    pub(crate) done_check: bool,
    /// `inference.instruction_files` is declared, an empty list included.
    pub(crate) instruction_files: bool,
    /// The resolved `lifecycle.conversation` is `threaded`.
    pub(crate) threaded: bool,
    /// The launch is `mur run --resume`.
    pub(crate) resume: bool,
    /// The session is a formation member.
    pub(crate) formation_member: bool,
}

impl UntrustedInputFacts {
    /// A capsule with no input path that can carry untrusted content: no tools, hooks, network,
    /// peer fetch, door tasks, done check or instruction files, a stateless conversation, an
    /// ordinary launch and no formation.
    #[cfg(test)]
    pub(crate) fn closed() -> Self {
        Self {
            process_transport: false,
            tools: Vec::new(),
            hooks: Vec::new(),
            network_allow: false,
            peer_fetch: false,
            task_acceptance: TaskAcceptance::None,
            done_check: false,
            instruction_files: false,
            threaded: false,
            resume: false,
            formation_member: false,
        }
    }
}

/// Every input path through which content the operator did not write can reach the model, one
/// reason each, naming the manifest key (or flag) that opens it. Empty when there is none, which
/// is the only case a trust notice may be omitted in.
pub(crate) fn untrusted_input_reasons(facts: &UntrustedInputFacts) -> Vec<String> {
    let mut reasons = Vec::new();
    if facts.process_transport {
        reasons.push(
            "inference.transport is process, so the harness reads files and command output the \
             runtime does not fence"
                .to_string(),
        );
    }
    if !facts.tools.is_empty() {
        reasons.push(format!(
            "the model is offered tools whose results are untrusted: {}",
            facts.tools.join(", ")
        ));
    }
    if !facts.hooks.is_empty() {
        reasons.push(format!(
            "artifacts declares runtime: hook artifacts, whose output can reach the model: {}",
            facts.hooks.join(", ")
        ));
    }
    if facts.network_allow {
        reasons.push("capabilities.network.allow is not empty".to_string());
    }
    if facts.peer_fetch {
        reasons.push("capabilities.peer_fetch is declared".to_string());
    }
    match facts.task_acceptance {
        TaskAcceptance::None => {}
        TaskAcceptance::Single => reasons.push(
            "lifecycle.task_acceptance is single, so the door accepts a task from another caller"
                .to_string(),
        ),
        TaskAcceptance::Queue => reasons.push(
            "lifecycle.task_acceptance is queue, so the door accepts tasks from other callers"
                .to_string(),
        ),
    }
    if facts.done_check {
        reasons.push("lifecycle.done_check is declared, and its output reaches the model".into());
    }
    if facts.instruction_files {
        reasons.push(
            "inference.instruction_files is declared, so files in the work folder reach the model"
                .to_string(),
        );
    }
    if facts.threaded {
        reasons.push(
            "lifecycle.conversation is threaded, so earlier tasks' content is carried forward"
                .to_string(),
        );
    }
    if facts.resume {
        reasons.push("the launch is mur run --resume, which loads a recorded conversation".into());
    }
    if facts.formation_member {
        reasons.push(
            "the session is a formation member, and other members' messages reach it".to_string(),
        );
    }
    reasons
}

/// Refuses an `omit` that names a trust notice while [`untrusted_input_reasons`] lists any input
/// path, with every notice named and every reason given. Descriptive parts are never refused.
pub(crate) fn check_trust_notices(
    omit: &[CapsuleBlockPart],
    facts: &UntrustedInputFacts,
) -> Result<(), RuntimeError> {
    let notices: Vec<&str> = CapsuleBlockPart::ALL
        .iter()
        .filter(|part| part.is_trust_notice() && omit.contains(part))
        .map(|part| part.wire_name())
        .collect();
    if notices.is_empty() {
        return Ok(());
    }
    let reasons = untrusted_input_reasons(facts);
    if reasons.is_empty() {
        return Ok(());
    }
    Err(RuntimeError::CapsuleBlockNoticeRequired {
        notices: notices.join(", "),
        reasons: reasons.join("; "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capsule_facts::test_default_facts;

    const NOTICE: &[CapsuleBlockPart] = &[CapsuleBlockPart::UntrustedContentNotice];

    #[test]
    fn capsule_block_closed_capsule_has_no_reasons_and_may_omit_both_notices() {
        let closed = UntrustedInputFacts::closed();
        assert!(untrusted_input_reasons(&closed).is_empty());
        assert!(check_trust_notices(CapsuleBlockPart::ALL, &closed).is_ok());
    }

    /// Each clause flipped alone, against the closed baseline, gives exactly its own reason.
    #[test]
    fn capsule_block_each_clause_alone_gives_exactly_its_reason() {
        type Flip = fn(&mut UntrustedInputFacts);
        let cases: [(Flip, &str); 12] = [
            (
                |f| f.process_transport = true,
                "inference.transport is process, so the harness reads files and command output \
                 the runtime does not fence",
            ),
            (
                |f| f.tools = vec!["bash".to_string(), "read_file".to_string()],
                "the model is offered tools whose results are untrusted: bash, read_file",
            ),
            (
                |f| f.hooks = vec!["memory-hook".to_string()],
                "artifacts declares runtime: hook artifacts, whose output can reach the model: \
                 memory-hook",
            ),
            (
                |f| f.network_allow = true,
                "capabilities.network.allow is not empty",
            ),
            (
                |f| f.peer_fetch = true,
                "capabilities.peer_fetch is declared",
            ),
            (
                |f| f.task_acceptance = TaskAcceptance::Single,
                "lifecycle.task_acceptance is single, so the door accepts a task from another \
                 caller",
            ),
            (
                |f| f.task_acceptance = TaskAcceptance::Queue,
                "lifecycle.task_acceptance is queue, so the door accepts tasks from other callers",
            ),
            (
                |f| f.done_check = true,
                "lifecycle.done_check is declared, and its output reaches the model",
            ),
            (
                |f| f.instruction_files = true,
                "inference.instruction_files is declared, so files in the work folder reach the \
                 model",
            ),
            (
                |f| f.threaded = true,
                "lifecycle.conversation is threaded, so earlier tasks' content is carried forward",
            ),
            (
                |f| f.resume = true,
                "the launch is mur run --resume, which loads a recorded conversation",
            ),
            (
                |f| f.formation_member = true,
                "the session is a formation member, and other members' messages reach it",
            ),
        ];
        for (flip, reason) in cases {
            let mut facts = UntrustedInputFacts::closed();
            flip(&mut facts);
            assert_eq!(untrusted_input_reasons(&facts), vec![reason.to_string()]);
            let error = check_trust_notices(NOTICE, &facts).unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "context.capsule_block.omit names untrusted_content_notice, which this \
                     capsule still needs: {reason}"
                )
            );
        }
    }

    #[test]
    fn capsule_block_refusal_names_both_notices_and_every_reason_in_clause_order() {
        let facts = UntrustedInputFacts {
            network_allow: true,
            task_acceptance: TaskAcceptance::Single,
            ..UntrustedInputFacts::closed()
        };
        let error = check_trust_notices(CapsuleBlockPart::ALL, &facts).unwrap_err();
        assert_eq!(
            error.to_string(),
            "context.capsule_block.omit names murmur_md_notice, untrusted_content_notice, which \
             this capsule still needs: capabilities.network.allow is not empty; \
             lifecycle.task_acceptance is single, so the door accepts a task from another caller"
        );
    }

    #[test]
    fn capsule_block_descriptive_omission_is_never_refused() {
        let open = UntrustedInputFacts {
            process_transport: true,
            tools: vec!["bash".to_string()],
            network_allow: true,
            task_acceptance: TaskAcceptance::Queue,
            formation_member: true,
            ..UntrustedInputFacts::closed()
        };
        let descriptive: Vec<_> = CapsuleBlockPart::ALL
            .iter()
            .copied()
            .filter(|part| !part.is_trust_notice())
            .collect();
        assert!(check_trust_notices(&descriptive, &open).is_ok());
        assert!(check_trust_notices(&[], &open).is_ok());
    }

    #[test]
    fn capsule_block_lines_name_their_parts_in_prompt_order() {
        let facts = test_default_facts();
        let header = HttpHeader {
            name: "c",
            version: "1.0.0",
            member: Some("a1"),
        };
        let parts: Vec<_> = capsule_block_lines(Some(header), &facts, None, &[])
            .into_iter()
            .map(|(part, _)| part)
            .collect();
        assert_eq!(
            parts,
            [
                CapsuleBlockPart::Name,
                CapsuleBlockPart::Version,
                CapsuleBlockPart::FormationMember,
                CapsuleBlockPart::WorkFolder,
                CapsuleBlockPart::Network,
                CapsuleBlockPart::Limits,
                CapsuleBlockPart::MurmurMdNotice,
                CapsuleBlockPart::UntrustedContentNotice,
            ]
        );
        let process: Vec<_> = capsule_block_lines(None, &facts, None, &[])
            .into_iter()
            .map(|(part, _)| part)
            .collect();
        assert_eq!(process, parts[3..]);
    }

    #[test]
    fn capsule_block_record_lists_received_and_omitted_parts() {
        let facts = test_default_facts();
        let header = HttpHeader {
            name: "c",
            version: "1.0.0",
            member: None,
        };
        let standard = capsule_block_lines(Some(header), &facts, None, &[]);
        assert_eq!(
            CapsuleBlockRecord::new(&standard, &[]),
            CapsuleBlockRecord {
                standard: true,
                received: vec![
                    "name",
                    "version",
                    "work_folder",
                    "network",
                    "limits",
                    "murmur_md_notice",
                    "untrusted_content_notice"
                ],
                omitted: vec![],
            }
        );
        // Omitting a part this session would not render still makes the block non-standard: the
        // record states what the manifest asked for.
        let omit = [CapsuleBlockPart::RuntimeFiles, CapsuleBlockPart::Name];
        let trimmed = capsule_block_lines(Some(header), &facts, None, &omit);
        assert_eq!(
            CapsuleBlockRecord::new(&trimmed, &omit),
            CapsuleBlockRecord {
                standard: false,
                received: vec![
                    "version",
                    "work_folder",
                    "network",
                    "limits",
                    "murmur_md_notice",
                    "untrusted_content_notice"
                ],
                omitted: vec!["name", "runtime_files"],
            }
        );
        let none = capsule_block_lines(Some(header), &facts, None, CapsuleBlockPart::ALL);
        assert!(none.is_empty());
        assert_eq!(
            CapsuleBlockRecord::new(&none, CapsuleBlockPart::ALL)
                .omitted
                .len(),
            9
        );
    }
}
