//! `murmur-summary.json`: what a roster package holds, generated from its files.
//!
//! [`roster_summary`] is the one entry point. It reads only the package's own entries — the
//! roster's `murmur.yaml` and `roster.yaml`, and each private member's `murmur.yaml` and
//! `murmur.lock` — never the environment, a store or the clock, so `mur build` and every command
//! that later checks an archive ([`verify_roster_files`]) compute the same bytes from the same
//! files.
//!
//! The document's `roster` object ([`roster_object`]) is self-contained, so a package holding
//! several rosters can embed one per roster.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::Path;

use serde_json::{json, Map, Value};
use thiserror::Error;
use zip::ZipArchive;

use crate::lockfile::parse_lockfile;
use crate::manifest::{Manifest, Requires};
use crate::manifest_path::MANIFEST_FILENAME;
use crate::roster::{MemberForm, Roster, RosterReachability, ROSTER_FILENAME};
use crate::runtime_manifest::RuntimeManifest;
use crate::zip_guard::{max_artifact_decompressed_bytes, normalized_entry_name};

/// The `runtime:` a roster package's `murmur.yaml` declares.
pub const ROSTER_RUNTIME: &str = "roster";

/// The archive entry the summary is packed under.
pub const ROSTER_SUMMARY_FILE: &str = "murmur-summary.json";

/// The `schema` this build writes and reads.
pub const ROSTER_SUMMARY_SCHEMA: u64 = 1;

/// The `murmur.lock` file name inside a private member's folder.
pub const MEMBER_LOCK_FILE: &str = "murmur.lock";

/// A package's files: archive entry name → bytes.
pub type PackageFiles = BTreeMap<String, Vec<u8>>;

#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum RosterSummaryError {
    /// The package's own `murmur.yaml` or `roster.yaml` is missing or does not parse.
    #[error("its {file} {reason}")]
    Package { file: String, reason: String },
    /// A private member's files are missing or do not agree.
    #[error("member '{member}': {reason}")]
    Member { member: String, reason: String },
    /// The packed summary is missing or differs from the one its files give.
    #[error("the packed {ROSTER_SUMMARY_FILE} {0} the summary of its files")]
    Mismatch(&'static str),
    /// The archive cannot be read.
    #[error("the archive cannot be read: {0}")]
    Archive(String),
}

/// A `source:` path as written, normalized lexically into the archive folder it names: `.`
/// segments dropped, each `..` taking back the segment before it. `None` when the path climbs out
/// of the roster folder, is absolute, or names the roster folder itself.
#[must_use]
pub fn normalize_member_source(source: &str) -> Option<String> {
    if source.starts_with('/') || Path::new(source).is_absolute() {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for part in source.split(['/', '\\']) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

fn package_file<'a>(files: &'a PackageFiles, name: &str) -> Result<&'a str, RosterSummaryError> {
    let bytes = files.get(name).ok_or_else(|| RosterSummaryError::Package {
        file: name.to_string(),
        reason: "is missing".to_string(),
    })?;
    std::str::from_utf8(bytes).map_err(|_| RosterSummaryError::Package {
        file: name.to_string(),
        reason: "is not UTF-8 text".to_string(),
    })
}

/// The summary document of the package `files`: `serde_json` pretty JSON with sorted keys and one
/// trailing newline.
pub fn roster_summary(files: &PackageFiles) -> Result<String, RosterSummaryError> {
    let manifest_text = package_file(files, MANIFEST_FILENAME)?;
    let manifest =
        Manifest::from_yaml_str(manifest_text).map_err(|error| RosterSummaryError::Package {
            file: MANIFEST_FILENAME.to_string(),
            reason: format!("does not parse: {error}"),
        })?;
    let document = json!({
        "schema": ROSTER_SUMMARY_SCHEMA,
        "type": ROSTER_RUNTIME,
        "name": manifest.name,
        "version": manifest.version,
        "requires": requires_json(&manifest.requires),
        "roster": roster_object(files, "")?,
    });
    let mut text = serde_json::to_string_pretty(&document)
        .unwrap_or_else(|error| unreachable!("a JSON value always serializes: {error}"));
    text.push('\n');
    Ok(text)
}

/// The `roster` object of the roster whose `roster.yaml` is at `<folder>/roster.yaml` in `files`,
/// `folder` empty for the package root. Member `source` folders are given relative to the package
/// root.
pub fn roster_object(files: &PackageFiles, folder: &str) -> Result<Value, RosterSummaryError> {
    let roster_entry = join_entry(folder, ROSTER_FILENAME);
    let roster = Roster::from_yaml_str(package_file(files, &roster_entry)?).map_err(|error| {
        RosterSummaryError::Package {
            file: roster_entry.clone(),
            reason: format!("does not parse: {error}"),
        }
    })?;
    let members = roster
        .members
        .iter()
        .map(|member| {
            let mut object = Map::new();
            object.insert("name".into(), json!(member.name));
            object.insert("entry".into(), json!(member.entry));
            object.insert("reads_lead".into(), json!(member.reads_lead));
            let mut overrides = Map::new();
            if let Some(model) = &member.inference.model {
                overrides.insert("model".into(), json!(model));
            }
            if let Some(effort) = &member.inference.effort {
                overrides.insert("effort".into(), json!(effort));
            }
            if let Some(thinking) = member.inference.thinking {
                overrides.insert("thinking".into(), json!(thinking.wire_name()));
            }
            object.insert("overrides".into(), Value::Object(overrides));
            match &member.form {
                MemberForm::Installed { capsule, version } => {
                    object.insert(
                        "published".into(),
                        json!({"name": capsule, "version": version}),
                    );
                }
                MemberForm::Source { source } => {
                    let fail = |reason: String| RosterSummaryError::Member {
                        member: member.name.clone(),
                        reason,
                    };
                    let joined = join_entry(folder, source);
                    let archive_folder = normalize_member_source(&joined).ok_or_else(|| {
                        fail(format!(
                            "source '{source}' does not name a folder inside the roster folder"
                        ))
                    })?;
                    private_member(files, &archive_folder, &mut object).map_err(fail)?;
                    object.insert("source".into(), json!(archive_folder));
                }
            }
            Ok(Value::Object(object))
        })
        .collect::<Result<Vec<_>, RosterSummaryError>>()?;
    Ok(json!({
        "members": members,
        "reachability": reachability_json(&roster.reachability),
    }))
}

/// The `capsule`, `requires`, `pins` and `permissions` of the private member packed under
/// `folder`.
fn private_member(
    files: &PackageFiles,
    folder: &str,
    object: &mut Map<String, Value>,
) -> Result<(), String> {
    let text = |name: &str| -> Result<String, String> {
        let entry = join_entry(folder, name);
        let bytes = files
            .get(&entry)
            .ok_or_else(|| format!("the package holds no {entry}"))?;
        String::from_utf8(bytes.clone()).map_err(|_| format!("its {entry} is not UTF-8 text"))
    };
    let manifest_text = text(MANIFEST_FILENAME)?;
    let manifest = RuntimeManifest::from_yaml_str_without_secrets(&manifest_text)
        .map_err(|error| format!("its {MANIFEST_FILENAME} does not parse: {error}"))?;
    let raw: serde_norway::Value = serde_norway::from_str(&manifest_text)
        .map_err(|error| format!("its {MANIFEST_FILENAME} does not parse: {error}"))?;
    let requires = Requires::from_manifest_yaml_value(&raw)
        .map_err(|error| format!("its {MANIFEST_FILENAME} {error}"))?;
    let permissions = match raw.get("capabilities") {
        None | Some(serde_norway::Value::Null) => Value::Object(Map::new()),
        Some(capabilities) => serde_json::to_value(capabilities).map_err(|error| {
            format!("its {MANIFEST_FILENAME} capabilities cannot be written as JSON: {error}")
        })?,
    };
    let lock = parse_lockfile(&text(MEMBER_LOCK_FILE)?)
        .map_err(|error| format!("its {MEMBER_LOCK_FILE} does not parse: {error}"))?;
    let pins = manifest
        .artifacts
        .iter()
        .filter(|artifact| artifact.source.is_none())
        .map(|artifact| {
            let locked = lock
                .artifact_for(&artifact.name)
                .ok_or_else(|| format!("its {MEMBER_LOCK_FILE} pins no '{}'", artifact.name))?;
            Ok(json!({
                "name": artifact.name,
                "version": artifact.version,
                "sha256": locked.sha256.any,
            }))
        })
        .collect::<Result<Vec<_>, String>>()?;
    object.insert(
        "capsule".into(),
        json!({"name": manifest.name, "version": manifest.version}),
    );
    object.insert("requires".into(), requires_json(&requires));
    object.insert("pins".into(), Value::Array(pins));
    object.insert("permissions".into(), permissions);
    Ok(())
}

fn join_entry(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_string()
    } else {
        format!("{folder}/{name}")
    }
}

fn requires_json(requires: &Requires) -> Value {
    serde_json::to_value(requires)
        .unwrap_or_else(|error| unreachable!("requires always serializes: {error}"))
}

fn reachability_json(reachability: &RosterReachability) -> Value {
    match reachability {
        RosterReachability::Closed => json!("none"),
        RosterReachability::All => json!("all"),
        RosterReachability::Rules(rules) => Value::Array(
            rules
                .iter()
                .map(|rule| json!({"from": rule.from, "to": rule.to}))
                .collect(),
        ),
    }
}

/// Whether the package `files` packs, as [`ROSTER_SUMMARY_FILE`], exactly the summary its other
/// files give.
pub fn verify_roster_files(files: &PackageFiles) -> Result<(), RosterSummaryError> {
    let expected = roster_summary(files)?;
    match files.get(ROSTER_SUMMARY_FILE) {
        None => Err(RosterSummaryError::Mismatch(
            "is missing, so it cannot match",
        )),
        Some(packed) if packed.as_slice() != expected.as_bytes() => {
            Err(RosterSummaryError::Mismatch("does not match"))
        }
        Some(_) => Ok(()),
    }
}

/// Every file entry of the `.mur.zip` `bytes`, under the archive guard's rules: an entry name that
/// escapes, a link entry or a total past [`max_artifact_decompressed_bytes`] is refused.
pub fn read_package_files(bytes: &[u8]) -> Result<PackageFiles, RosterSummaryError> {
    let archive_error = |reason: String| RosterSummaryError::Archive(reason);
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|error| archive_error(error.to_string()))?;
    let cap = max_artifact_decompressed_bytes();
    let mut total: u64 = 0;
    let mut files = PackageFiles::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .map_err(|error| archive_error(error.to_string()))?;
        if entry.is_dir() {
            continue;
        }
        let raw_name = entry
            .name()
            .map_err(|error| archive_error(error.to_string()))?
            .into_owned();
        if entry.is_symlink() {
            return Err(archive_error(format!("entry '{raw_name}' is a link")));
        }
        let name =
            normalized_entry_name(&raw_name).map_err(|error| archive_error(error.to_string()))?;
        let mut content = Vec::new();
        let remaining = cap.saturating_sub(total);
        entry
            .by_ref()
            .take(remaining.saturating_add(1))
            .read_to_end(&mut content)
            .map_err(|error| archive_error(format!("entry '{raw_name}': {error}")))?;
        total = total.saturating_add(content.len() as u64);
        if total > cap {
            return Err(archive_error(format!(
                "its entries decompress past {cap} bytes"
            )));
        }
        if files.insert(name.clone(), content).is_some() {
            return Err(archive_error(format!("entry '{name}' appears twice")));
        }
    }
    Ok(files)
}

/// [`verify_roster_files`] over the `.mur.zip` `bytes`.
pub fn verify_roster_archive(bytes: &[u8]) -> Result<(), RosterSummaryError> {
    verify_roster_files(&read_package_files(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEAD: &str = "name: lead-capsule
version: 0.3.0
runtime: capsule
execution: static
requires:
  mur: 0.18.0
artifacts:
  - name: ana/driver-anthropic
    version: 0.1.0
    runtime: driver
    gateway:
      endpoint: http://127.0.0.1:9
      api_key: ${REVIEW_KEY}
  - name: ana/tool-search
    version: 1.2.0
    runtime: tool
capabilities:
  network:
    allow: [localhost, api.example.com]
  shell:
    allow: [git]
inference:
  transport: http
  model: test-model
  driver:
    artifact: ana/driver-anthropic
";

    const LOCK: &str = "lock_version: 3
artifacts:
  - name: ana/driver-anthropic
    resolved_version: 0.1.0
    sha256:
      any: 1111111111111111111111111111111111111111111111111111111111111111
    origin: operator
  - name: ana/tool-search
    resolved_version: 1.2.0
    sha256:
      any: 2222222222222222222222222222222222222222222222222222222222222222
    origin: operator
";

    fn files() -> PackageFiles {
        PackageFiles::from([
            (
                "murmur.yaml".to_string(),
                b"name: roster-review\nversion: 0.1.0\nruntime: roster\ndescription: Reviews.\nrequires:\n  mur: 0.18.0\n  nexus: 1.0.0\n".to_vec(),
            ),
            (
                "roster.yaml".to_string(),
                b"roster_version: 1\nmembers:\n  - name: lead\n    source: ./capsules/./lead\n    entry: true\n    model: big-model\n    effort: high\n  - name: helper\n    capsule: ana/helper-capsule\n    version: 0.1.0\n    reads_lead: true\nreachability: all\n".to_vec(),
            ),
            ("capsules/lead/murmur.yaml".to_string(), LEAD.as_bytes().to_vec()),
            ("capsules/lead/murmur.lock".to_string(), LOCK.as_bytes().to_vec()),
        ])
    }

    const EXPECTED: &str = r#"{
  "name": "roster-review",
  "requires": {
    "mur": "0.18.0",
    "nexus": "1.0.0"
  },
  "roster": {
    "members": [
      {
        "capsule": {
          "name": "lead-capsule",
          "version": "0.3.0"
        },
        "entry": true,
        "name": "lead",
        "overrides": {
          "effort": "high",
          "model": "big-model"
        },
        "permissions": {
          "network": {
            "allow": [
              "localhost",
              "api.example.com"
            ]
          },
          "shell": {
            "allow": [
              "git"
            ]
          }
        },
        "pins": [
          {
            "name": "ana/driver-anthropic",
            "sha256": "1111111111111111111111111111111111111111111111111111111111111111",
            "version": "0.1.0"
          },
          {
            "name": "ana/tool-search",
            "sha256": "2222222222222222222222222222222222222222222222222222222222222222",
            "version": "1.2.0"
          }
        ],
        "reads_lead": false,
        "requires": {
          "mur": "0.18.0"
        },
        "source": "capsules/lead"
      },
      {
        "entry": false,
        "name": "helper",
        "overrides": {},
        "published": {
          "name": "ana/helper-capsule",
          "version": "0.1.0"
        },
        "reads_lead": true
      }
    ],
    "reachability": "all"
  },
  "schema": 1,
  "type": "roster",
  "version": "0.1.0"
}
"#;

    /// The summary is read from the files and nothing else: the same bytes under any `HOME` and
    /// whether or not the gateway's key variable is set, and no secret value or host path in it.
    #[test]
    fn the_summary_is_the_files_and_nothing_else() {
        let secret = "sk-review-secret-value";
        let home = tempfile::tempdir().unwrap();
        let before = std::env::var_os("HOME");
        let first = roster_summary(&files()).unwrap();
        // nextest runs each test in a process of its own, so no other test sees these.
        std::env::set_var("REVIEW_KEY", secret);
        std::env::set_var("HOME", home.path());
        let second = roster_summary(&files()).unwrap();
        std::env::remove_var("REVIEW_KEY");
        match before {
            Some(value) => std::env::set_var("HOME", value),
            None => std::env::remove_var("HOME"),
        }
        assert_eq!(first, second);
        assert_eq!(first, EXPECTED);
        assert!(!first.contains(secret));
        assert!(!first.contains(&home.path().display().to_string()));
        assert!(!first.contains("\"/"), "no absolute path");

        let mut packed = files();
        packed.insert(ROSTER_SUMMARY_FILE.to_string(), first.into_bytes());
        verify_roster_files(&packed).unwrap();
        packed
            .get_mut("roster.yaml")
            .unwrap()
            .extend_from_slice(b"\n");
        verify_roster_files(&packed).unwrap();
        let roster = packed.get_mut("roster.yaml").unwrap();
        *roster = String::from_utf8(roster.clone())
            .unwrap()
            .replace("effort: high", "effort: low")
            .into_bytes();
        assert_eq!(
            verify_roster_files(&packed),
            Err(RosterSummaryError::Mismatch("does not match"))
        );
    }
}
