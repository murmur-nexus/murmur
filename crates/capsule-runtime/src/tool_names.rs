//! The tool name of an artifact inside one staged session.
//!
//! A capsule declares artifacts by full name, `<scope>/<name>`, and a model is offered each by its
//! tool name, the bare part: the tool it calls, its `<runtime dir>/tools/<name>/` directory and
//! every key the session dispatches on. Staging refuses two artifacts that would share a tool name,
//! then renames the request once ([`localize_artifact_names`]) so the rest of the session works in
//! tool names alone. What leaves the session — the store, the lock, trace identity, `manage.*` and
//! roost requests — goes back to the full name through the map that rename returns.

use std::collections::HashMap;

use murmur_artifact::tool_name_of;

use crate::errors::RuntimeError;
use crate::types::StageRequest;

/// Refuses the first two declared names that share a tool name.
///
/// `names` are the names as declared: full names, and the bare names of `source:` entries. Called
/// from `stage_session` ahead of every resolve, and from `mur run`'s pre-flight beside
/// [`crate::runtime::check_no_reserved_tool_names`].
pub fn check_unique_tool_names<'a, I>(names: I) -> Result<(), RuntimeError>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut seen: HashMap<&str, &str> = HashMap::new();
    for name in names {
        let tool = tool_name_of(name);
        if let Some(first) = seen.insert(tool, name) {
            return Err(RuntimeError::DuplicateToolName {
                first: first.to_string(),
                second: name.to_string(),
                tool: tool.to_string(),
            });
        }
    }
    Ok(())
}

/// Anthropic's rule for an API tool name, as a regular expression. OpenAI accepts the same
/// characters.
///
/// [`is_provider_tool_name`] is the check; this is the text error messages and docs quote.
pub const PROVIDER_TOOL_NAME_PATTERN: &str = "^[a-zA-Z0-9_-]{1,128}$";

/// Whether a provider accepts `name` as an API tool name: 1 to 128 bytes, each an ASCII letter, an
/// ASCII digit, `_` or `-` ([`PROVIDER_TOOL_NAME_PATTERN`]).
#[must_use]
pub fn is_provider_tool_name(name: &str) -> bool {
    (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
}

/// One `capabilities.shell.allow` entry a provider would refuse as a tool name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefusedToolName {
    /// The entry's position in `capabilities.shell.allow`.
    pub index: usize,
    /// The entry as declared.
    pub name: String,
}

/// Refuses an http capsule whose tool array would carry a `capabilities.shell.allow` name a
/// provider refuses as a tool name, naming every such entry at once.
///
/// On `inference.transport: http` the runtime writes one synthetic tool per `shell.allow` entry
/// under the entry's own name, and the driver sends that name to the provider as an API tool name;
/// a name outside [`PROVIDER_TOOL_NAME_PATTERN`] is answered with HTTP 400 on the first model
/// call. `code_mode` with `tools_visible: false` limits the http tool array to the names
/// [`crate::code_mode::offered_only_for`] returns, so there an entry is checked only if it is one
/// of those names; no other entry reaches the provider.
///
/// Every entry passes under any other `transport`. Under `process` the runtime serves these names
/// to the harness over its tool server; the check leaves them alone because the harness, not
/// murmur, decides what the provider sees. `None` (a script capsule) has no model. `manifest`
/// labels the manifest in the refusal.
///
/// Called from `stage_session` and from `mur run`, each ahead of every resolve and right after
/// [`crate::runtime::check_env_allow_reaches_guests`], and from `mur doctor` as an error.
pub fn check_provider_tool_names(
    manifest: &str,
    transport: Option<&str>,
    shell_allow: &[String],
    code_mode: Option<&murmur_artifact::CodeModeConfig>,
) -> Result<(), RuntimeError> {
    if transport != Some("http") {
        return Ok(());
    }
    let offered = code_mode.and_then(crate::code_mode::offered_only_for);
    let entries: Vec<RefusedToolName> = shell_allow
        .iter()
        .enumerate()
        .filter(|(_, name)| {
            offered
                .as_ref()
                .is_none_or(|offered| offered.contains(name))
        })
        .filter(|(_, name)| !is_provider_tool_name(name))
        .map(|(index, name)| RefusedToolName {
            index,
            name: name.clone(),
        })
        .collect();
    if entries.is_empty() {
        return Ok(());
    }
    Err(RuntimeError::ProviderToolNameRefused {
        manifest: manifest.to_string(),
        entries,
    })
}

/// The `E-CAP-023` entry list: `capabilities.shell.allow[<index>] '<name>'`, comma-joined.
pub(crate) fn describe_refused_tool_names(entries: &[RefusedToolName]) -> String {
    entries
        .iter()
        .map(|entry| format!("capabilities.shell.allow[{}] '{}'", entry.index, entry.name))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Rename every artifact reference in `request` to its tool name — the artifact entries, the tool
/// allowlist, and the inference block's driver, alternate drivers and system-prompt artifact — and
/// return each tool name's full name. Run after [`check_unique_tool_names`], which makes the map
/// one-to-one.
pub(crate) fn localize_artifact_names(request: &mut StageRequest) -> HashMap<String, String> {
    let mut full_names = HashMap::with_capacity(request.artifacts.len());
    for artifact in &mut request.artifacts {
        let tool = tool_name_of(&artifact.name).to_string();
        full_names.insert(tool.clone(), std::mem::replace(&mut artifact.name, tool));
    }
    request.allowlisted_tools = request
        .allowlisted_tools
        .iter()
        .map(|name| tool_name_of(name).to_string())
        .collect();
    if let Some(inference) = request.inference.as_mut() {
        if let Some(driver) = inference.driver.as_mut() {
            driver.artifact = tool_name_of(&driver.artifact).to_string();
        }
        for alternate in &mut inference.alternates {
            alternate.driver = tool_name_of(&alternate.driver).to_string();
        }
        if let Some(artifact) = inference.system_prompt_artifact.as_mut() {
            *artifact = tool_name_of(artifact).to_string();
        }
    }
    full_names
}

/// The `capabilities.spawn.allow` entry a `delegate-task` call or a plan's `capsule` step names by
/// its bare part. A name no entry has is returned as given, so mur-roost's referee refuses it in
/// its own words; the manifest parser keeps the bare parts of the entries unique.
pub fn spawn_target(spawn_allow: &[String], capsule: &str) -> String {
    spawn_allow
        .iter()
        .find(|entry| tool_name_of(entry) == capsule)
        .cloned()
        .unwrap_or_else(|| capsule.to_string())
}

/// The full name of the artifact a session knows as `tool`, or `tool` itself for one with no full
/// name: a `source:` skill, or a runtime-provided tool.
pub(crate) fn full_name_of<'a>(full_names: &'a HashMap<String, String>, tool: &'a str) -> &'a str {
    full_names.get(tool).map_or(tool, String::as_str)
}

#[cfg(test)]
mod tests {
    use murmur_artifact::CodeModeConfig;

    use super::*;

    #[test]
    fn unique_tool_names_refuses_two_scopes_with_one_name() {
        let error = check_unique_tool_names(["murmur/tool-editor", "ana/tool-editor"]).unwrap_err();
        let RuntimeError::DuplicateToolName {
            first,
            second,
            tool,
        } = &error
        else {
            panic!("expected DuplicateToolName, got {error:?}");
        };
        assert_eq!(first, "murmur/tool-editor");
        assert_eq!(second, "ana/tool-editor");
        assert_eq!(tool, "tool-editor");
        let message = error.to_string();
        for part in ["murmur/tool-editor", "ana/tool-editor", "'tool-editor'"] {
            assert!(message.contains(part), "{message}");
        }
    }

    #[test]
    fn unique_tool_names_refuses_a_source_skill_beside_a_resolved_artifact() {
        let error = check_unique_tool_names(["tool-editor", "murmur/tool-editor"]).unwrap_err();
        assert!(matches!(error, RuntimeError::DuplicateToolName { .. }));
    }

    #[test]
    fn delegate_task_spawn_target_maps_a_bare_name_to_its_entry() {
        let allow = vec!["local/worker".to_string(), "ana/reviewer".to_string()];
        assert_eq!(spawn_target(&allow, "worker"), "local/worker");
        assert_eq!(spawn_target(&allow, "reviewer"), "ana/reviewer");
        assert_eq!(spawn_target(&allow, "stranger"), "stranger");
    }

    fn allow(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_string()).collect()
    }

    #[test]
    fn provider_tool_name_accepts_the_pattern_at_both_length_bounds() {
        assert!(is_provider_tool_name("a"));
        assert!(is_provider_tool_name("_"));
        let longest: String = "aZ9_-".repeat(26).chars().take(128).collect();
        assert_eq!(longest.len(), 128);
        assert!(is_provider_tool_name(&longest));
        assert!(is_provider_tool_name("x86_64-linux-gnu-gcc"));
    }

    #[test]
    fn provider_tool_name_refuses_long_dotted_plus_and_non_ascii_names() {
        let too_long = "a".repeat(129);
        for name in ["", too_long.as_str(), "ld.bfd", "ld.lld", "g++", "café"] {
            assert!(!is_provider_tool_name(name), "{name:?} should be refused");
        }
    }

    #[test]
    fn provider_tool_names_pass_everything_off_http() {
        let names = allow(&["ld.bfd", "g++", "café"]);
        check_provider_tool_names("murmur.yaml", Some("process"), &names, None).unwrap();
        check_provider_tool_names("murmur.yaml", None, &names, None).unwrap();
    }

    #[test]
    fn provider_tool_names_accept_an_all_matching_http_list() {
        let names = allow(&["bash", "x86_64-linux-gnu-gcc", "my_tool"]);
        check_provider_tool_names("murmur.yaml", Some("http"), &names, None).unwrap();
        check_provider_tool_names("murmur.yaml", Some("http"), &[], None).unwrap();
    }

    #[test]
    fn provider_tool_names_report_every_bad_entry_once_in_order() {
        let names = allow(&["bash", "ld.bfd", "git", "g++", "café", "ld.bfd"]);
        let error =
            check_provider_tool_names("/p/murmur.yaml", Some("http"), &names, None).unwrap_err();
        let RuntimeError::ProviderToolNameRefused { manifest, entries } = &error else {
            panic!("expected ProviderToolNameRefused, got {error:?}");
        };
        assert_eq!(manifest, "/p/murmur.yaml");
        let found: Vec<(usize, &str)> = entries
            .iter()
            .map(|entry| (entry.index, entry.name.as_str()))
            .collect();
        assert_eq!(
            found,
            [(1, "ld.bfd"), (3, "g++"), (4, "café"), (5, "ld.bfd")]
        );
        let message = error.to_string();
        assert!(!message.contains('\n'), "{message}");
        for part in [
            "/p/murmur.yaml",
            "capabilities.shell.allow[1] 'ld.bfd'",
            "capabilities.shell.allow[3] 'g++'",
            "capabilities.shell.allow[4] 'café'",
            "capabilities.shell.allow[5] 'ld.bfd'",
            "inference.transport: http",
            PROVIDER_TOOL_NAME_PATTERN,
        ] {
            assert!(message.contains(part), "{part:?} missing from: {message}");
        }
        assert!(!message.contains("'bash'"), "{message}");
        assert!(!message.contains("'git'"), "{message}");
    }

    fn counter_code_mode(tools_visible: bool, detach_after_secs: Option<u64>) -> CodeModeConfig {
        CodeModeConfig {
            repl: "local/counter-tool".into(),
            detach_after_secs,
            tools_visible,
        }
    }

    #[test]
    fn provider_tool_names_skip_names_code_mode_does_not_offer() {
        let names = allow(&["bash", "ld.bfd"]);
        for detach_after_secs in [None, Some(30)] {
            let code_mode = counter_code_mode(false, detach_after_secs);
            check_provider_tool_names("murmur.yaml", Some("http"), &names, Some(&code_mode))
                .unwrap();
        }
    }

    #[test]
    fn provider_tool_names_check_every_name_when_code_mode_tools_are_visible() {
        let names = allow(&["bash", "ld.bfd"]);
        let code_mode = counter_code_mode(true, None);
        let error =
            check_provider_tool_names("murmur.yaml", Some("http"), &names, Some(&code_mode))
                .unwrap_err();
        let RuntimeError::ProviderToolNameRefused { entries, .. } = &error else {
            panic!("expected ProviderToolNameRefused, got {error:?}");
        };
        assert_eq!(
            entries,
            &[RefusedToolName {
                index: 1,
                name: "ld.bfd".to_string(),
            }]
        );
    }

    #[test]
    fn unique_tool_names_accepts_distinct_tool_names() {
        check_unique_tool_names(["murmur/tool-editor", "ana/tool-x", "local-skill"]).unwrap();
    }
}
