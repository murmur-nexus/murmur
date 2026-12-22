//! The `roster.yaml` format: a formation's members, its entry member, and which members may call
//! which.
//!
//! This module parses the file's shape and nothing else. Whether two members share a name, whether
//! exactly one is the entry member, whether a rule names a member that exists or calls the entry
//! member, and everything about the capsules the members name are decided by admission in
//! `capsule-runtime`, which reads the stores.
//!
//! The parse is strict: a key this build does not know is a refusal, not a `W-SEC-019` warning. A
//! roster authorizes peer traffic, so a misspelt `reachability` must not read as a closed roster.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_norway::Value;
use thiserror::Error;

use crate::artifact_name::ArtifactName;
use crate::manifest::describe_yaml_shape;
use crate::registry::is_reserved_version;
use crate::runtime_manifest::{effort_value_problem, InferenceConfig, ThinkingMode};

/// Filename of a project's formation roster, read from the directory that holds `murmur.yaml`.
pub const ROSTER_FILENAME: &str = "roster.yaml";

/// The only `roster_version` this build reads.
pub const ROSTER_VERSION: u64 = 1;

/// Longest member name `roster.yaml` accepts, in characters.
pub const MAX_MEMBER_NAME_LEN: usize = 32;

const TOP_LEVEL_KEYS: &[&str] = &["roster_version", "members", "reachability"];
const MEMBER_KEYS: &[&str] = &[
    "name",
    "capsule",
    "version",
    "source",
    "entry",
    "model",
    "effort",
    "thinking",
    "reads_lead",
];
const RULE_KEYS: &[&str] = &["from", "to"];

/// The `reachability` string that expands to every pair of members that both serve peers, except
/// pairs into the entry member, which admission never makes.
pub const REACHABILITY_ALL: &str = "all";

/// Resolve the roster path for a project directory.
#[must_use]
pub fn resolve_roster_path(project_dir: &Path) -> PathBuf {
    project_dir.join(ROSTER_FILENAME)
}

/// A parsed `roster.yaml`.
///
/// Every shape rule has held: names match the member-name pattern, capsules are valid artifact
/// names, versions are exact, and no rule calls itself. Nothing cross-member has been checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Roster {
    /// In the order the file lists them. Admission reports faults in this order.
    pub members: Vec<RosterMember>,
    pub reachability: RosterReachability,
}

/// One `members[]` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterMember {
    /// The member's name within this roster, matching `^[a-z][a-z0-9-]{0,31}$`. Distinct from
    /// the capsule it runs: two members may run the same capsule.
    pub name: String,
    /// What the member runs: an installed artifact or a capsule folder.
    pub form: MemberForm,
    /// `entry: true`. `false` when the key is absent.
    pub entry: bool,
    /// The member's `model`, `effort` and `thinking`; empty when it sets none.
    pub inference: RosterInference,
    /// `reads_lead: true`: the member may read the entry member's work folder, and nothing can
    /// write there. `false` when the key is absent. Never `true` on the entry member.
    pub reads_lead: bool,
}

/// A member's `model`, `effort` and `thinking`: each one set takes the place of the member's
/// manifest's `inference.model`, `inference.effort` or `inference.thinking`, and each one left
/// out keeps the manifest's value. Alternates and a compaction block's own model are never
/// touched.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RosterInference {
    /// Never blank.
    pub model: Option<String>,
    /// A value [`effort_value_problem`] accepts.
    pub effort: Option<String>,
    pub thinking: Option<ThinkingMode>,
}

impl RosterInference {
    /// Whether no key is set, so the member runs exactly what its manifest says.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.model.is_none() && self.effort.is_none() && self.thinking.is_none()
    }

    /// The keys that are set, as `roster.yaml` names them, in the order `model`, `effort`,
    /// `thinking`.
    #[must_use]
    pub fn keys(&self) -> Vec<&'static str> {
        [
            ("model", self.model.is_some()),
            ("effort", self.effort.is_some()),
            ("thinking", self.thinking.is_some()),
        ]
        .into_iter()
        .filter_map(|(key, set)| set.then_some(key))
        .collect()
    }

    /// Writes every set key over `inference`'s own. The only place roster keys meet a manifest:
    /// admission checks, and `mur run` stages, what this returns.
    pub fn apply_to(&self, inference: &mut InferenceConfig) {
        if let Some(model) = &self.model {
            inference.model.clone_from(model);
        }
        if let Some(effort) = &self.effort {
            inference.effort = Some(effort.clone());
        }
        if let Some(thinking) = self.thinking {
            inference.thinking = Some(thinking);
        }
    }
}

/// The two things a member can run. A member declares exactly one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemberForm {
    /// `capsule` with `version`: an installed artifact.
    Installed {
        /// The full artifact name.
        capsule: String,
        /// The exact version, as written. Never blank and never a reserved alias.
        version: String,
    },
    /// `source`: a folder holding the capsule's `murmur.yaml` and the `murmur.lock` that pins its
    /// artifacts.
    Source {
        /// The path as written: relative to the directory holding `roster.yaml`, never blank and
        /// never absolute. It may climb out of that directory with `..`.
        source: String,
    },
}

/// The declared `reachability`, before admission expands it into edges.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RosterReachability {
    /// No `reachability` key, or an empty list: no member may call another.
    Closed,
    /// `reachability: all`.
    All,
    /// A non-empty list of rules, in file order.
    Rules(Vec<ReachabilityRule>),
}

/// One `reachability[]` rule: `from` may call each member in `to`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReachabilityRule {
    pub from: String,
    /// Non-empty, and never containing `from`. A name listed twice is kept as written.
    pub to: Vec<String>,
}

#[derive(Debug, Error)]
pub enum RosterError {
    #[error("{ROSTER_FILENAME} not found at {}", path.display())]
    NotFound { path: PathBuf },
    #[error("failed to read {ROSTER_FILENAME} at {}: {source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// Every shape fault. The message starts with `roster.yaml`, names the key path, and names
    /// the member when the fault is inside a member entry that has a usable name. `hint` is set
    /// when the fault has a fix of its own to name, as a bare `capsule:` does.
    #[error("{message}")]
    Malformed {
        message: String,
        hint: Option<String>,
    },
}

/// Read and parse the roster at `path`.
pub fn load_roster(path: &Path) -> Result<Roster, RosterError> {
    let text = fs::read_to_string(path).map_err(|source| {
        if source.kind() == io::ErrorKind::NotFound {
            RosterError::NotFound {
                path: path.to_path_buf(),
            }
        } else {
            RosterError::Read {
                path: path.to_path_buf(),
                source,
            }
        }
    })?;
    Roster::from_yaml_str(&text)
}

/// Why `name` is not a usable member name, or `None` when it is.
#[must_use]
pub fn member_name_format_error(name: &str) -> Option<String> {
    let mut chars = name.chars();
    match chars.next() {
        None => return Some("must not be empty".to_string()),
        Some(first) if !first.is_ascii_lowercase() => {
            return Some("must start with a lowercase letter".to_string())
        }
        Some(_) => {}
    }
    if name.chars().count() > MAX_MEMBER_NAME_LEN {
        return Some(format!("must be at most {MAX_MEMBER_NAME_LEN} characters"));
    }
    if let Some(bad) = chars.find(|c| !(c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '-'))
    {
        return Some(format!(
            "may contain only lowercase letters, digits and '-' (found {bad:?})"
        ));
    }
    None
}

impl Roster {
    /// Parse `roster.yaml` text. Every refusal is [`RosterError::Malformed`].
    pub fn from_yaml_str(input: &str) -> Result<Self, RosterError> {
        let document: Value =
            serde_norway::from_str(input).map_err(|err| match err.location() {
                Some(location) => malformed(format!(
                    "{ROSTER_FILENAME}: YAML syntax error at line {}, column {}: {err}",
                    location.line(),
                    location.column()
                )),
                None => malformed(format!("{ROSTER_FILENAME}: YAML syntax error: {err}")),
            })?;

        let Value::Mapping(top) = document else {
            return Err(malformed(format!(
                "{ROSTER_FILENAME}: must be a mapping with `roster_version` and `members`, found {}",
                describe_yaml_shape(&document)
            )));
        };
        refuse_unknown_keys(&top, TOP_LEVEL_KEYS, "", None)?;

        match present(top.get("roster_version")) {
            None => return Err(fault("roster_version", None, "is required")),
            Some(Value::Number(number)) if number.as_u64() == Some(ROSTER_VERSION) => {}
            Some(other) => {
                return Err(fault(
                    "roster_version",
                    None,
                    &format!(
                        "must be {ROSTER_VERSION}, the only roster format this build reads; found \
                         {}",
                        describe_yaml_shape(other)
                    ),
                ))
            }
        }

        let entries = match present(top.get("members")) {
            None => return Err(fault("members", None, "is required")),
            Some(Value::Sequence(entries)) if entries.is_empty() => {
                return Err(fault("members", None, "must list at least one member"))
            }
            Some(Value::Sequence(entries)) => entries,
            Some(other) => {
                return Err(fault(
                    "members",
                    None,
                    &format!("must be a list, found {}", describe_yaml_shape(other)),
                ))
            }
        };
        let mut members = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| parse_member(index, entry))
            .collect::<Result<Vec<_>, _>>()?;

        let reachability = match present(top.get("reachability")) {
            None => RosterReachability::Closed,
            Some(Value::String(word)) if word == REACHABILITY_ALL => RosterReachability::All,
            Some(Value::String(word)) => {
                return Err(fault(
                    "reachability",
                    None,
                    &format!(
                        "'{word}' is not a reachability; write `{REACHABILITY_ALL}` or a list of \
                         rules"
                    ),
                ))
            }
            Some(Value::Sequence(rules)) if rules.is_empty() => RosterReachability::Closed,
            Some(Value::Sequence(rules)) => RosterReachability::Rules(
                rules
                    .iter()
                    .enumerate()
                    .map(|(index, rule)| parse_rule(index, rule))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            Some(other) => {
                return Err(fault(
                    "reachability",
                    None,
                    &format!(
                        "must be `{REACHABILITY_ALL}` or a list of rules, found {}",
                        describe_yaml_shape(other)
                    ),
                ))
            }
        };

        // A `serde_norway::Value` holds an unquoted `1.10` as the float 1.1, so the version text is
        // read a second time through `String`, which keeps the scalar exactly as written — the
        // same reading `artifacts[].version` gets in `murmur.yaml`.
        let texts: VersionTexts = serde_norway::from_str(input)
            .map_err(|err| malformed(format!("{ROSTER_FILENAME}: members[].version: {err}")))?;
        for (member, text) in members.iter_mut().zip(texts.members) {
            if let (MemberForm::Installed { version, .. }, Some(text)) =
                (&mut member.form, text.version)
            {
                *version = text;
            }
        }

        Ok(Roster {
            members,
            reachability,
        })
    }
}

#[derive(Deserialize)]
struct VersionTexts {
    members: Vec<VersionText>,
}

#[derive(Deserialize)]
struct VersionText {
    #[serde(default)]
    version: Option<String>,
}

fn parse_member(index: usize, entry: &Value) -> Result<RosterMember, RosterError> {
    let path = format!("members[{index}]");
    let Value::Mapping(fields) = entry else {
        return Err(fault(
            &path,
            None,
            &format!("must be a mapping, found {}", describe_yaml_shape(entry)),
        ));
    };
    // The member's own name labels every later fault in this entry, once it is a usable one.
    let label = match present(fields.get("name")) {
        Some(Value::String(name)) if member_name_format_error(name).is_none() => {
            Some(name.as_str())
        }
        _ => None,
    };
    refuse_unknown_keys(fields, MEMBER_KEYS, &path, label)?;

    let name = match present(fields.get("name")) {
        None => return Err(fault(&format!("{path}.name"), None, "is required")),
        Some(Value::String(name)) => {
            if let Some(problem) = member_name_format_error(name) {
                return Err(fault(
                    &format!("{path}.name"),
                    None,
                    &format!("'{name}' {problem}; a member name matches ^[a-z][a-z0-9-]{{0,31}}$"),
                ));
            }
            name.clone()
        }
        Some(other) => {
            return Err(fault(
                &format!("{path}.name"),
                None,
                &format!("must be a string, found {}", describe_yaml_shape(other)),
            ))
        }
    };
    let label = Some(name.as_str());

    let form = match (
        present(fields.get("capsule")),
        present(fields.get("source")),
    ) {
        (Some(_), Some(_)) => {
            return Err(fault(
                &path,
                label,
                &format!("declares both `capsule` and `source`; {MEMBER_FORMS}"),
            ))
        }
        (None, None) if present(fields.get("version")).is_some() => {
            return Err(fault(
                &format!("{path}.capsule"),
                label,
                &format!("is required beside `version`; {MEMBER_FORMS}"),
            ))
        }
        (None, None) => {
            return Err(fault(
                &path,
                label,
                &format!("declares neither `capsule` nor `source`; {MEMBER_FORMS}"),
            ))
        }
        (None, Some(source)) => parse_source(&path, label, source, fields)?,
        (Some(capsule), None) => MemberForm::Installed {
            capsule: parse_capsule(&path, label, capsule)?,
            version: parse_version(&path, label, present(fields.get("version")))?,
        },
    };

    let entry = match present(fields.get("entry")) {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(fault(
                &format!("{path}.entry"),
                label,
                &format!(
                    "must be true or false, found {}",
                    describe_yaml_shape(other)
                ),
            ))
        }
    };

    let inference = parse_inference(&path, label, fields)?;
    let reads_lead = match present(fields.get("reads_lead")) {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        Some(other) => {
            return Err(fault(
                &format!("{path}.reads_lead"),
                label,
                &format!(
                    "must be true or false, found {}",
                    describe_yaml_shape(other)
                ),
            ))
        }
    };
    if entry && reads_lead {
        return Err(fault(
            &format!("{path}.reads_lead"),
            label,
            "is for peers; the entry member works in the lead folder itself",
        ));
    }

    Ok(RosterMember {
        name,
        form,
        entry,
        inference,
        reads_lead,
    })
}

/// A member's `model`, `effort` and `thinking`, read with the manifest's own rules for each.
fn parse_inference(
    path: &str,
    label: Option<&str>,
    fields: &serde_norway::Mapping,
) -> Result<RosterInference, RosterError> {
    let model = match present(fields.get("model")) {
        None => None,
        Some(Value::String(model)) if model.trim().is_empty() => {
            return Err(fault(
                &format!("{path}.model"),
                label,
                "must not be blank; leave the key out to keep the manifest's inference.model",
            ))
        }
        Some(Value::String(model)) => Some(model.clone()),
        Some(other) => {
            return Err(fault(
                &format!("{path}.model"),
                label,
                &format!(
                    "must be a model name string, found {}",
                    describe_yaml_shape(other)
                ),
            ))
        }
    };
    let effort = match present(fields.get("effort")) {
        None => None,
        Some(Value::String(effort)) => match effort_value_problem(effort) {
            None => Some(effort.clone()),
            Some(problem) => return Err(fault(&format!("{path}.effort"), label, &problem)),
        },
        Some(other) => {
            return Err(fault(
                &format!("{path}.effort"),
                label,
                &format!(
                    "must be a string, the provider's own effort word; found {}",
                    describe_yaml_shape(other)
                ),
            ))
        }
    };
    let thinking = match present(fields.get("thinking")) {
        None => None,
        Some(value) => {
            let mode = match value {
                Value::String(word) => ThinkingMode::from_wire(word),
                _ => None,
            };
            if mode.is_none() {
                let found = match value {
                    Value::String(word) => format!("'{word}'"),
                    other => describe_yaml_shape(other).to_string(),
                };
                return Err(fault(
                    &format!("{path}.thinking"),
                    label,
                    &format!("must be enabled or disabled, found {found}"),
                ));
            }
            mode
        }
    };

    Ok(RosterInference {
        model,
        effort,
        thinking,
    })
}

/// The two member forms, as a refusal states them so its reader learns the fix.
const MEMBER_FORMS: &str = "a member is either an installed artifact, named by `capsule` with \
                            `version`, or a capsule folder beside the roster, named by `source`";

fn parse_capsule(path: &str, label: Option<&str>, capsule: &Value) -> Result<String, RosterError> {
    match capsule {
        Value::String(capsule) => {
            if let Err(error) = ArtifactName::parse(capsule) {
                return Err(RosterError::Malformed {
                    message: fault_message(&format!("{path}.capsule"), label, &error.to_string()),
                    hint: error.hint(),
                });
            }
            Ok(capsule.clone())
        }
        other => Err(fault(
            &format!("{path}.capsule"),
            label,
            &format!("must be a string, found {}", describe_yaml_shape(other)),
        )),
    }
}

// Only a string can be blank or a reserved alias. A number or boolean is a version by its text,
// which `Roster::from_yaml_str` reads afterwards.
fn parse_version(
    path: &str,
    label: Option<&str>,
    version: Option<&Value>,
) -> Result<String, RosterError> {
    match version {
        None => Err(fault(&format!("{path}.version"), label, "is required")),
        Some(Value::String(version)) => {
            if version.trim().is_empty() {
                return Err(fault(
                    &format!("{path}.version"),
                    label,
                    "must not be blank; a member pins an exact version",
                ));
            }
            if is_reserved_version(version) {
                return Err(fault(
                    &format!("{path}.version"),
                    label,
                    &format!(
                        "'{version}' is a reserved alias, not an exact version; pin the version \
                         the member runs"
                    ),
                ));
            }
            Ok(version.clone())
        }
        Some(Value::Number(number)) => Ok(number.to_string()),
        Some(Value::Bool(flag)) => Ok(flag.to_string()),
        Some(other) => Err(fault(
            &format!("{path}.version"),
            label,
            &format!(
                "must be a version string, found {}",
                describe_yaml_shape(other)
            ),
        )),
    }
}

/// A `source` member: a relative path, and no `version`, since the folder's `murmur.lock` pins
/// what it runs.
fn parse_source(
    path: &str,
    label: Option<&str>,
    source: &Value,
    fields: &serde_norway::Mapping,
) -> Result<MemberForm, RosterError> {
    let key = format!("{path}.source");
    let source = match source {
        Value::String(source) if source.trim().is_empty() => {
            return Err(fault(
                &key,
                label,
                "must not be blank; name the capsule folder relative to roster.yaml",
            ))
        }
        Value::String(source) if Path::new(source).has_root() => {
            return Err(fault(
                &key,
                label,
                &format!(
                    "'{source}' is absolute; a source is relative to the directory holding \
                     roster.yaml, so the roster travels with its folder"
                ),
            ))
        }
        Value::String(source) => source.clone(),
        other => {
            return Err(fault(
                &key,
                label,
                &format!(
                    "must be a folder path, found {}",
                    describe_yaml_shape(other)
                ),
            ))
        }
    };
    if present(fields.get("version")).is_some() {
        return Err(fault(
            &format!("{path}.version"),
            label,
            "is not allowed beside `source`: a source member runs what its folder's murmur.lock \
             pins; give `version` only to a member named by `capsule`",
        ));
    }
    Ok(MemberForm::Source { source })
}

fn parse_rule(index: usize, rule: &Value) -> Result<ReachabilityRule, RosterError> {
    let path = format!("reachability[{index}]");
    let Value::Mapping(fields) = rule else {
        return Err(fault(
            &path,
            None,
            &format!(
                "must be a mapping with `from` and `to`, found {}",
                describe_yaml_shape(rule)
            ),
        ));
    };
    refuse_unknown_keys(fields, RULE_KEYS, &path, None)?;

    let from = match present(fields.get("from")) {
        None => return Err(fault(&format!("{path}.from"), None, "is required")),
        Some(Value::String(from)) => from.clone(),
        Some(other) => {
            return Err(fault(
                &format!("{path}.from"),
                None,
                &format!(
                    "must be a member name, found {}",
                    describe_yaml_shape(other)
                ),
            ))
        }
    };

    let to = match present(fields.get("to")) {
        None => return Err(fault(&format!("{path}.to"), None, "is required")),
        Some(Value::Sequence(names)) if names.is_empty() => {
            return Err(fault(
                &format!("{path}.to"),
                None,
                &format!("must name at least one member '{from}' may call"),
            ))
        }
        Some(Value::Sequence(names)) => names
            .iter()
            .enumerate()
            .map(|(position, name)| match name {
                Value::String(name) => Ok(name.clone()),
                other => Err(fault(
                    &format!("{path}.to[{position}]"),
                    None,
                    &format!(
                        "must be a member name, found {}",
                        describe_yaml_shape(other)
                    ),
                )),
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(other) => {
            return Err(fault(
                &format!("{path}.to"),
                None,
                &format!(
                    "must be a list of member names, found {}",
                    describe_yaml_shape(other)
                ),
            ))
        }
    };

    if to.contains(&from) {
        return Err(fault(
            &format!("{path}.to"),
            None,
            &format!("lists '{from}', the rule's own `from`; a member never calls itself"),
        ));
    }

    Ok(ReachabilityRule { from, to })
}

/// A key whose value is YAML null reads as absent, so `entry:` with nothing after it is the
/// default and `name:` with nothing after it is missing.
fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

fn refuse_unknown_keys(
    fields: &serde_norway::Mapping,
    known: &[&str],
    path: &str,
    member: Option<&str>,
) -> Result<(), RosterError> {
    let unknown: BTreeSet<String> = fields
        .keys()
        .filter(|key| !key.as_str().is_some_and(|key| known.contains(&key)))
        .map(|key| match key {
            Value::String(key) => key.clone(),
            other => serde_norway::to_string(other)
                .map(|text| text.trim_end().to_string())
                .unwrap_or_else(|_| describe_yaml_shape(other).to_string()),
        })
        .collect();
    let Some(first) = unknown.first() else {
        return Ok(());
    };
    let key_path = if path.is_empty() {
        first.clone()
    } else {
        format!("{path}.{first}")
    };
    let block = if path.is_empty() {
        "the top level".to_string()
    } else {
        format!("`{path}`")
    };
    Err(fault(
        &key_path,
        member,
        &format!(
            "unknown key; {block} accepts only {}",
            known
                .iter()
                .map(|key| format!("`{key}`"))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    ))
}

fn fault(key_path: &str, member: Option<&str>, problem: &str) -> RosterError {
    malformed(fault_message(key_path, member, problem))
}

fn fault_message(key_path: &str, member: Option<&str>, problem: &str) -> String {
    let mut message = format!("{ROSTER_FILENAME}: {key_path}");
    if let Some(member) = member {
        let _ = write!(message, " (member '{member}')");
    }
    let _ = write!(message, ": {problem}");
    message
}

fn malformed(message: String) -> RosterError {
    RosterError::Malformed {
        message,
        hint: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S1: &str = "roster_version: 1
members:
  - name: planner
    capsule: local/planner
    version: 0.3.0
    entry: true
  - name: coder
    capsule: local/coder
    version: 1.2.0
  - name: reviewer
    capsule: local/reviewer
    version: 0.9.0
reachability:
  - from: planner
    to: [coder, reviewer]
  - from: reviewer
    to: [coder]
";

    fn member(name: &str, capsule: &str, version: &str, entry: bool) -> RosterMember {
        RosterMember {
            name: name.to_string(),
            form: MemberForm::Installed {
                capsule: capsule.to_string(),
                version: version.to_string(),
            },
            entry,
            inference: RosterInference::default(),
            reads_lead: false,
        }
    }

    /// The refusal message for `input`, which must be refused.
    fn refusal(input: &str) -> String {
        match Roster::from_yaml_str(input) {
            Err(RosterError::Malformed { message, .. }) => message,
            other => panic!("expected a Malformed refusal for:\n{input}\ngot {other:?}"),
        }
    }

    /// S1 with `members[1]` (coder) given `extra` as an additional line.
    fn s1_with_coder_line(extra: &str) -> String {
        S1.replace(
            "    version: 1.2.0\n",
            &format!("    version: 1.2.0\n    {extra}\n"),
        )
    }

    #[test]
    fn resolve_roster_path_joins_roster_filename() {
        assert_eq!(
            resolve_roster_path(Path::new("/tmp/project")),
            PathBuf::from("/tmp/project/roster.yaml")
        );
    }

    #[test]
    fn the_documented_roster_parses_with_omitted_entry_as_false() {
        let roster = Roster::from_yaml_str(S1).unwrap();
        assert_eq!(
            roster.members,
            vec![
                member("planner", "local/planner", "0.3.0", true),
                member("coder", "local/coder", "1.2.0", false),
                member("reviewer", "local/reviewer", "0.9.0", false),
            ]
        );
        assert_eq!(
            roster.reachability,
            RosterReachability::Rules(vec![
                ReachabilityRule {
                    from: "planner".to_string(),
                    to: vec!["coder".to_string(), "reviewer".to_string()],
                },
                ReachabilityRule {
                    from: "reviewer".to_string(),
                    to: vec!["coder".to_string()],
                },
            ])
        );

        // A member's model, effort and thinking: `null` is unset, the rest is kept as written.
        let roster = Roster::from_yaml_str(&s1_with_coder_line(
            "model: null\n    effort: low\n    thinking: disabled",
        ))
        .unwrap();
        let inference = &roster.members[1].inference;
        assert_eq!(
            inference,
            &RosterInference {
                model: None,
                effort: Some("low".to_string()),
                thinking: Some(ThinkingMode::Disabled),
            }
        );
        assert_eq!(inference.keys(), ["effort", "thinking"]);
        assert!(roster.members[0].inference.is_empty());
        // `reads_lead` reads like `entry`: as written, and false when absent.
        let roster = Roster::from_yaml_str(
            "roster_version: 1\nmembers:\n  - {name: lead, capsule: local/lead, version: 1.0.0, entry: true}\n  \
             - {name: reader, capsule: local/r, version: 1.0.0, reads_lead: true}\n  \
             - {name: quiet, capsule: local/q, version: 1.0.0, reads_lead: false}\n  \
             - {name: plain, capsule: local/p, version: 1.0.0}\n",
        )
        .unwrap();
        let flags: Vec<_> = roster
            .members
            .iter()
            .map(|member| (member.name.as_str(), member.reads_lead))
            .collect();
        assert_eq!(
            flags,
            [
                ("lead", false),
                ("reader", true),
                ("quiet", false),
                ("plain", false)
            ]
        );
    }

    /// A `source` member keeps its path and its model, effort and thinking as written, and the
    /// version texts of the installed members around it still land on their own members.
    #[test]
    fn a_source_member_parses_beside_installed_members() {
        let roster = Roster::from_yaml_str(
            "roster_version: 1\nmembers:\n  - {name: lead, source: ../capsules/lead, entry: true, \
             model: model-a, effort: low}\n  \
             - {name: coder, capsule: local/coder, version: 1.10}\n",
        )
        .unwrap();
        assert_eq!(
            roster.members,
            vec![
                RosterMember {
                    name: "lead".to_string(),
                    form: MemberForm::Source {
                        source: "../capsules/lead".to_string(),
                    },
                    entry: true,
                    inference: RosterInference {
                        model: Some("model-a".to_string()),
                        effort: Some("low".to_string()),
                        thinking: None,
                    },
                    reads_lead: false,
                },
                member("coder", "local/coder", "1.10", false),
            ]
        );
    }

    #[test]
    fn absent_and_empty_reachability_are_closed_and_all_is_all() {
        let base =
            "roster_version: 1\nmembers:\n  - {name: a, capsule: local/a, version: 1.0.0, entry: true}\n";
        for tail in ["", "reachability: []\n", "reachability:\n"] {
            let roster = Roster::from_yaml_str(&format!("{base}{tail}")).unwrap();
            assert_eq!(roster.reachability, RosterReachability::Closed, "{tail:?}");
        }
        let roster = Roster::from_yaml_str(&format!("{base}reachability: all\n")).unwrap();
        assert_eq!(roster.reachability, RosterReachability::All);
    }

    #[test]
    fn version_keeps_every_scalar_form_exactly_as_written() {
        for (written, read) in [
            ("1.10", "1.10"),
            ("1.0", "1.0"),
            ("1", "1"),
            ("'1.2.0'", "1.2.0"),
            ("\"2.0\"", "2.0"),
            ("1.2.0-rc.1", "1.2.0-rc.1"),
        ] {
            let roster = Roster::from_yaml_str(&format!(
                "roster_version: 1\nmembers:\n  - name: a\n    capsule: local/a\n    version: {written}\n"
            ))
            .unwrap();
            assert_eq!(
                roster.members[0].form,
                MemberForm::Installed {
                    capsule: "local/a".to_string(),
                    version: read.to_string(),
                },
                "{written}"
            );
        }
    }

    #[test]
    fn shape_only_duplicates_entries_and_unknown_rule_names_parse() {
        let roster = Roster::from_yaml_str(
            "roster_version: 1\nmembers:\n  - {name: coder, capsule: local/coder, version: 1.2.0}\n  \
             - {name: coder, capsule: local/coder, version: 1.2.0}\nreachability:\n  - from: ghost\n    \
             to: [tester]\n",
        )
        .unwrap();
        assert_eq!(roster.members.len(), 2);
        assert!(roster.members.iter().all(|member| !member.entry));
    }

    #[test]
    fn every_shape_fault_is_refused_naming_its_key_path() {
        let cases: Vec<(String, &[&str])> = vec![
            (
                "members: [\n".to_string(),
                &["roster.yaml", "YAML syntax error"],
            ),
            (
                S1.replace("roster_version: 1\n", ""),
                &["roster_version", "is required"],
            ),
            (
                S1.replace("roster_version: 1", "roster_version: 2"),
                &["roster_version", "must be 1"],
            ),
            (
                "roster_version: 1\nmembers: []\n".to_string(),
                &["members", "at least one"],
            ),
            (
                format!("{S1}reachabilty: all\n"),
                &["reachabilty", "unknown key"],
            ),
            (
                s1_with_coder_line("sha: abc"),
                &[
                    "members[1].sha",
                    "member 'coder'",
                    "unknown key",
                    "`reads_lead`",
                ],
            ),
            (
                S1.replace(
                    "    to: [coder]\n",
                    "    to: [coder]\n    skills: [review]\n",
                ),
                &["reachability[1].skills", "unknown key"],
            ),
            (
                S1.replace("    capsule: local/coder\n", ""),
                &["members[1].capsule", "member 'coder'", "is required"],
            ),
            (
                S1.replace("name: planner", "name: Planner"),
                &["members[0].name", "'Planner'"],
            ),
            (
                S1.replace("name: coder", "name: a_b"),
                &["members[1].name", "'a_b'"],
            ),
            (
                S1.replace("name: coder", &format!("name: {}", "a".repeat(33))),
                &["members[1].name", "at most 32"],
            ),
            (
                S1.replace("version: 1.2.0", "version: latest"),
                &["members[1].version", "member 'coder'", "reserved alias"],
            ),
            (
                S1.replace("version: 1.2.0", "version: \"\""),
                &["members[1].version", "member 'coder'", "blank"],
            ),
            (
                format!(
                    "{}reachability: some\n",
                    S1.split("reachability:").next().unwrap()
                ),
                &["reachability", "'some'"],
            ),
            (
                S1.replace("to: [coder]", "to: []"),
                &["reachability[1].to", "at least one"],
            ),
            (
                S1.replace(
                    "  - from: reviewer\n    to: [coder]",
                    "  - {from: coder, to: [coder]}",
                ),
                &["reachability[1].to", "'coder'", "never calls itself"],
            ),
            (
                S1.replace("entry: true", "entry: yes-please"),
                &["members[0].entry", "true or false"],
            ),
            (
                s1_with_coder_line("reads_lead: sometimes"),
                &["members[1].reads_lead", "member 'coder'", "true or false"],
            ),
            (
                S1.replace("entry: true", "entry: true\n    reads_lead: true"),
                &["members[0].reads_lead", "member 'planner'", "entry member"],
            ),
            ("- a\n".to_string(), &["roster.yaml", "must be a mapping"]),
            (
                s1_with_coder_line("source: ../coder"),
                &[
                    "members[1]",
                    "member 'coder'",
                    "both `capsule` and `source`",
                ],
            ),
            (
                S1.replace("    capsule: local/coder\n    version: 1.2.0\n", ""),
                &[
                    "members[1]",
                    "member 'coder'",
                    "neither `capsule` nor `source`",
                ],
            ),
            (
                S1.replace("    capsule: local/coder\n", "    source: ../coder\n"),
                &["members[1].version", "member 'coder'", "beside `source`"],
            ),
            (
                S1.replace(
                    "    capsule: local/coder\n    version: 1.2.0\n",
                    "    source: /srv/coder\n",
                ),
                &["members[1].source", "member 'coder'", "absolute"],
            ),
            (
                S1.replace(
                    "    capsule: local/coder\n    version: 1.2.0\n",
                    "    source: \"  \"\n",
                ),
                &["members[1].source", "member 'coder'", "blank"],
            ),
            (
                S1.replace(
                    "    capsule: local/coder\n    version: 1.2.0\n",
                    "    source: [a]\n",
                ),
                &["members[1].source", "member 'coder'", "folder path"],
            ),
            (
                s1_with_coder_line("effort: very high"),
                &["members[1].effort", "member 'coder'"],
            ),
            (
                s1_with_coder_line("effort: 3"),
                &["members[1].effort", "member 'coder'"],
            ),
            (
                s1_with_coder_line("effort: \"\""),
                &["members[1].effort", "member 'coder'"],
            ),
            (
                s1_with_coder_line("thinking: maybe"),
                &["members[1].thinking", "member 'coder'", "'maybe'"],
            ),
            (
                s1_with_coder_line("model: \"\""),
                &["members[1].model", "member 'coder'"],
            ),
            (
                s1_with_coder_line("model: [a]"),
                &["members[1].model", "member 'coder'"],
            ),
        ];
        for (input, needles) in cases {
            let message = refusal(&input);
            assert!(message.starts_with("roster.yaml"), "{message}");
            for needle in needles {
                assert!(
                    message.contains(needle),
                    "expected {needle:?} in {message:?}"
                );
            }
        }
    }

    #[test]
    fn roster_refuses_a_bare_capsule_naming_the_member_with_the_scoped_hint() {
        let input = S1.replace("capsule: local/planner", "capsule: crew-lead");
        match Roster::from_yaml_str(&input) {
            Err(RosterError::Malformed { message, hint }) => {
                assert_eq!(
                    message,
                    "roster.yaml: members[0].capsule (member 'planner'): 'crew-lead' is not a full \
                     artifact name: an artifact is named <scope>/<name>"
                );
                let hint = hint.expect("a bare capsule carries the scoped hint");
                assert!(hint.contains("local/crew-lead"), "{hint}");
                assert!(hint.contains("murmur/crew-lead"), "{hint}");
            }
            other => panic!("expected a Malformed refusal, got {other:?}"),
        }
    }

    #[test]
    fn roster_refuses_a_malformed_capsule_with_the_part_reason_and_no_hint() {
        let input = S1.replace("capsule: local/coder", "capsule: a/b/c");
        match Roster::from_yaml_str(&input) {
            Err(RosterError::Malformed { message, hint }) => {
                assert!(message.contains("members[1].capsule"), "{message}");
                assert!(message.contains("exactly one '/'"), "{message}");
                assert_eq!(hint, None);
            }
            other => panic!("expected a Malformed refusal, got {other:?}"),
        }
    }

    #[test]
    fn member_name_pattern_boundaries() {
        assert_eq!(member_name_format_error("a"), None);
        assert_eq!(member_name_format_error("a-1"), None);
        assert_eq!(member_name_format_error(&"a".repeat(32)), None);
        for bad in ["", "1a", "-a", "A", "a_b", "a.b"] {
            assert!(member_name_format_error(bad).is_some(), "{bad:?}");
        }
        assert!(member_name_format_error(&"a".repeat(33)).is_some());
    }

    #[test]
    fn load_roster_reports_a_missing_file_as_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let error = load_roster(&resolve_roster_path(dir.path())).unwrap_err();
        assert!(matches!(error, RosterError::NotFound { .. }), "{error:?}");
        assert!(error.to_string().starts_with("roster.yaml not found"));
    }
}
