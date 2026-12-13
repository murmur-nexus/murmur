use clap::Subcommand;

use crate::{
    config::{
        is_literal_inference_api_key, is_valid_credential_name, load_mur_config,
        load_mur_config_if_exists, load_project_mur_config_if_exists, project_mur_config_path,
        save_mur_config, save_project_mur_config, MurConfig, ScopesConfig,
    },
    error::{CliError, E_CFG_002, E_CFG_003, E_CFG_006},
    source::scope_policy::{parse_allow, ScopePolicy},
    stance::GLOBAL_CONFIG,
};

/// Every key `mur config set` writes: the list its unsupported-key hint prints. `mur config get`
/// reads each of them except [`SECRET_KEYS`].
const SUPPORTED_KEYS: &[&str] = &[
    "registry.index_url",
    SCOPES_ALLOW_KEY,
    "inference.provider",
    "inference.model",
    "inference.api_key",
    "inference.endpoint",
    SPEND_MACHINE_KEY,
    "credentials.<NAME>",
];

/// The [`SUPPORTED_KEYS`] entries `mur config get` refuses to print.
const SECRET_KEYS: &[&str] = &["inference.api_key", "credentials.<NAME>"];

const CREDENTIALS_PREFIX: &str = "credentials.";

/// Set from a comma-separated value: `murmur,acme`, `*` for every scope, or an empty value for
/// none.
const SCOPES_ALLOW_KEY: &str = "registry.scopes.allow";

/// Set from a positive whole number of tokens; `0` is refused here because loading the file
/// refuses it too.
const SPEND_MACHINE_KEY: &str = "spend.machine_tokens_per_day";

/// Printed whenever `inference.api_key` is set: `mur new` reads that scalar, and `mur run` does
/// not.
const INFERENCE_API_KEY_NOTE: &str =
    "note: mur run does not read inference.api_key; a manifest's `gateway.api_key: ${NAME}` is \
     read from credentials.<NAME> — set it with `mur config set -g credentials.<NAME> <key>`";

/// A key [`MurConfig`] reads that `mur config set` does not write and `mur config get` does not
/// read: the operator edits it in the file. To make one settable, move it to [`SUPPORTED_KEYS`]
/// and give it an arm in [`apply_key`] and [`config_value`].
struct HandEditKey {
    key: &'static str,
    /// The bare section name, when this is the section's only key, so `cgroup` alone matches
    /// `cgroup.user_scope`.
    section: Option<&'static str>,
    /// Read from `~/.murmur/config.yaml` only, so the hint names that file whatever `-g` says.
    global_only: bool,
    /// Why the key is edited by hand, as the hint's first clause.
    reason: &'static str,
}

const HAND_EDIT_KEYS: &[HandEditKey] = &[
    HandEditKey {
        key: "registry.sources",
        section: None,
        global_only: false,
        reason: "registry.sources is a list of sources, each a `repo:` and a `token:`",
    },
    HandEditKey {
        key: "beta.enabled",
        section: Some("beta"),
        global_only: false,
        reason: "beta.enabled is a list of beta feature names",
    },
    HandEditKey {
        key: "containment",
        section: None,
        global_only: false,
        reason: "containment is a containment class that is checked when the config is loaded",
    },
    HandEditKey {
        key: "host_paths",
        section: None,
        global_only: true,
        reason: "host_paths is a list of host folders that only the global config may hold",
    },
    HandEditKey {
        key: "cgroup.user_scope",
        section: Some("cgroup"),
        global_only: true,
        reason: "cgroup.user_scope is a systemd unit name that only the global config may set",
    },
    HandEditKey {
        key: "oauth",
        section: None,
        global_only: true,
        reason: "oauth is a map of OAuth credential entries that only the global config may hold",
    },
];

impl HandEditKey {
    /// Whether `key` names this key or a path inside it (`host_paths[0].path`,
    /// `registry.sources.0.repo`).
    fn matches(&self, key: &str) -> bool {
        self.section == Some(key)
            || key.strip_prefix(self.key).is_some_and(|rest| {
                rest.is_empty() || rest.starts_with('.') || rest.starts_with('[')
            })
    }
}

/// The two `mur config` commands that take a key, for the wording of their refusals.
#[derive(Clone, Copy)]
enum Verb {
    Set,
    Get,
}

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// Set a config key. Writes the project-level file (<cwd>/.murmur/config.yaml) by
    /// default; use -g to write ~/.murmur/config.yaml instead.
    Set {
        /// Dotted config key (registry.index_url, registry.scopes.allow, inference.provider,
        /// inference.model, inference.api_key, inference.endpoint, spend.machine_tokens_per_day,
        /// or credentials.<NAME> with -g). registry.scopes.allow takes a comma-separated list of
        /// scopes, or '*' for every scope; spend.machine_tokens_per_day takes a positive whole
        /// number of tokens
        key: String,

        /// Value to write
        // `-5` must reach the key's own value check, not be refused as an unknown flag.
        #[arg(allow_negative_numbers = true)]
        value: String,

        /// Write to the global config (~/.murmur/config.yaml) instead of the
        /// project-level file (<cwd>/.murmur/config.yaml)
        #[arg(short = 'g', long)]
        global: bool,
    },
    /// Print a config key's value from the file `mur config set` writes: the project-level file
    /// (<cwd>/.murmur/config.yaml) by default, ~/.murmur/config.yaml with -g. An unset key prints
    /// nothing on stdout and a note on stderr
    Get {
        /// Dotted config key: any key `mur config set` takes except inference.api_key and
        /// credentials.<NAME>, which hold secrets
        key: String,

        /// Read the global config (~/.murmur/config.yaml) instead of the project-level file
        /// (<cwd>/.murmur/config.yaml)
        #[arg(short = 'g', long)]
        global: bool,
    },
    /// Print the scopes mur may fetch artifacts from (registry.scopes.allow), then what
    /// /etc/murmur/config.yaml, ~/.murmur/config.yaml and <cwd>/.murmur/config.yaml each set
    Scopes,
}

pub fn run_config(command: &ConfigCommand) -> Result<(), CliError> {
    match command {
        ConfigCommand::Set { key, value, global } => run_config_set(key, value, *global),
        ConfigCommand::Get { key, global } => run_config_get(key, *global),
        ConfigCommand::Scopes => {
            capsule_runtime::report_print!("{}", ScopePolicy::load()?.render());
            Ok(())
        }
    }
}

/// A settable key: one of [`SUPPORTED_KEYS`]' scalars, or one entry of the `credentials:` map.
enum ConfigKey<'a> {
    Scalar(&'a str),
    Credential(&'a str),
}

fn parse_key(key: &str, global: bool) -> Result<ConfigKey<'_>, CliError> {
    if let Some(name) = key.strip_prefix(CREDENTIALS_PREFIX) {
        if !is_valid_credential_name(name) {
            return Err(CliError::with_hint(
                E_CFG_002,
                format!("unsupported config key '{key}'"),
                "a credential name is uppercase letters, digits and underscores, starting with a \
                 letter or underscore — the NAME a manifest writes as `gateway.api_key: ${NAME}`",
            ));
        }
        if !global {
            return Err(CliError::with_hint(
                E_CFG_002,
                format!("'{key}' can only be set in the global config"),
                format!(
                    "credentials are read from the global config (~/.murmur/config.yaml) only; \
                     run `mur config set -g {key} <key>`"
                ),
            ));
        }
        return Ok(ConfigKey::Credential(name));
    }
    refuse_hand_edit_key(key, global, Verb::Set)?;
    if !SUPPORTED_KEYS.contains(&key) {
        return Err(unsupported_key(key, SUPPORTED_KEYS));
    }
    Ok(ConfigKey::Scalar(key))
}

/// `E-CFG-002` for a key outside `keys`, listing them.
fn unsupported_key(key: &str, keys: &[&str]) -> CliError {
    CliError::with_hint(
        E_CFG_002,
        format!("unsupported config key '{key}'"),
        format!("supported keys: {}", keys.join(", ")),
    )
}

/// `E-CFG-002` for a [`HAND_EDIT_KEYS`] key, with a hint naming the file to edit.
fn refuse_hand_edit_key(key: &str, global: bool, verb: Verb) -> Result<(), CliError> {
    let Some(entry) = HAND_EDIT_KEYS.iter().find(|entry| entry.matches(key)) else {
        return Ok(());
    };
    let in_global = global || entry.global_only;
    let file = config_file_label(in_global)?;
    let reason = entry.reason;
    let beta = entry.key == "beta.enabled";
    let (message, hint) = match verb {
        Verb::Set => (
            format!("mur config set does not write {key}"),
            if beta && in_global {
                format!(
                    "{reason}; run `mur beta enable <feature>` or `mur beta disable <feature>`, \
                     or edit {file}"
                )
            } else if beta {
                format!(
                    "{reason}; edit {file} by hand (`mur beta enable <feature>` and \
                     `mur beta disable <feature>` write the global config only)"
                )
            } else {
                format!("{reason}; edit {file} to change it")
            },
        ),
        Verb::Get => (
            format!("mur config get does not read {key}"),
            if beta {
                format!(
                    "{reason}; `mur beta list` prints the features enabled, or read or edit \
                     it in {file}"
                )
            } else {
                format!("{reason}; read or edit it in {file}")
            },
        ),
    };
    Err(CliError::with_hint(E_CFG_002, message, hint))
}

/// The file a command with or without `-g` reads or writes, as its messages name it.
fn config_file_label(global: bool) -> Result<String, CliError> {
    Ok(if global {
        GLOBAL_CONFIG.to_string()
    } else {
        project_mur_config_path()?.display().to_string()
    })
}

/// `spend.machine_tokens_per_day`'s value, or `E-CFG-006` quoting it. Digits only: `u64`'s own
/// parse also takes a leading `+`.
fn token_count(key: &str, value: &str) -> Result<u64, CliError> {
    let digits = !value.is_empty() && value.bytes().all(|byte| byte.is_ascii_digit());
    match value.parse::<u64>() {
        Ok(tokens) if digits && tokens > 0 => Ok(tokens),
        _ => Err(CliError::with_hint(
            E_CFG_006,
            format!("{key} must be a positive whole number of tokens, not '{value}'"),
            format!(
                "give a whole number above 0 with no separators, such as 20000000 — see {}",
                murmur_artifact::diagnostic_link("E-CFG-006")
            ),
        )),
    }
}

fn run_config_set(key: &str, value: &str, global: bool) -> Result<(), CliError> {
    let target = parse_key(key, global)?;
    if key == SCOPES_ALLOW_KEY {
        parse_allow(&scope_entries(value)).map_err(|(index, reason)| {
            CliError::with_hint(
                E_CFG_003,
                format!("{SCOPES_ALLOW_KEY} entry {} {reason}", index + 1),
                "give scopes separated by commas, such as `murmur,acme`, or '*' for every scope",
            )
        })?;
    }
    if key == SPEND_MACHINE_KEY {
        token_count(key, value)?;
    }

    if key == "inference.api_key" {
        capsule_runtime::report_eprintln!("{INFERENCE_API_KEY_NOTE}");
        if !global && is_literal_inference_api_key(value) {
            let path = project_mur_config_path()?;
            capsule_runtime::report_eprintln!(
                "warning: writing a literal inference.api_key to {} has no effect; \
                 inference.api_key is always read from the global config \
                 (~/.murmur/config.yaml) — this project-level value will be ignored when \
                 resolving effective config",
                path.display()
            );
        }
    }

    let mut config = if global {
        load_mur_config()?
    } else {
        load_project_mur_config_if_exists()?.unwrap_or_default()
    };

    apply_key(&mut config, &target, value)?;

    if global {
        save_mur_config(&config)?;
    } else {
        save_project_mur_config(&config)?;
    }
    capsule_runtime::report_println!("{}", set_message(key, global)?);

    Ok(())
}

/// The confirmation `mur config set` prints. Names the key and the file, never the value.
fn set_message(key: &str, global: bool) -> Result<String, CliError> {
    Ok(format!("Set {key} in {}", config_file_label(global)?))
}

fn apply_key(config: &mut MurConfig, key: &ConfigKey<'_>, value: &str) -> Result<(), CliError> {
    let key = match key {
        ConfigKey::Credential(name) => {
            config
                .credentials
                .insert((*name).to_string(), value.to_string());
            return Ok(());
        }
        ConfigKey::Scalar(key) => *key,
    };
    match key {
        "registry.index_url" => config.registry.index_url = Some(value.to_string()),
        SCOPES_ALLOW_KEY => {
            config.registry.scopes = Some(ScopesConfig {
                allow: Some(scope_entries(value)),
            })
        }
        "inference.provider" | "inference.model" | "inference.api_key" | "inference.endpoint" => {
            let inference = config.inference.get_or_insert_with(Default::default);
            match key {
                "inference.provider" => inference.provider = value.to_string(),
                "inference.model" => inference.model = value.to_string(),
                "inference.api_key" => inference.api_key = value.to_string(),
                "inference.endpoint" => inference.endpoint = value.to_string(),
                _ => unreachable!(),
            }
        }
        SPEND_MACHINE_KEY => {
            config
                .spend
                .get_or_insert_with(Default::default)
                .machine_tokens_per_day = Some(token_count(key, value)?);
        }
        _ => unreachable!("SUPPORTED_KEYS should have rejected this key"),
    }
    Ok(())
}

/// The [`SUPPORTED_KEYS`] `mur config get` prints.
fn readable_keys() -> Vec<&'static str> {
    SUPPORTED_KEYS
        .iter()
        .copied()
        .filter(|key| !SECRET_KEYS.contains(key))
        .collect()
}

/// `key`'s value in the file `mur config set` with the same `global` writes, in the form `set`
/// takes back; `None` when the key is unset there or the file is missing. Reads only: nothing is
/// created or written. Refuses the secrets, the [`HAND_EDIT_KEYS`] and unknown keys with
/// `E-CFG-002`.
fn config_value(key: &str, global: bool) -> Result<Option<String>, CliError> {
    let credential = key.starts_with(CREDENTIALS_PREFIX);
    if credential || key == "inference.api_key" {
        return Err(CliError::with_hint(
            E_CFG_002,
            format!("mur config get does not print {key}"),
            format!(
                "it holds a secret; open {} to read it",
                config_file_label(global || credential)?
            ),
        ));
    }
    refuse_hand_edit_key(key, global, Verb::Get)?;
    if !readable_keys().contains(&key) {
        return Err(unsupported_key(key, &readable_keys()));
    }

    let config = if global {
        load_mur_config_if_exists()?
    } else {
        load_project_mur_config_if_exists()?
    }
    .unwrap_or_default();
    let inference = |field: fn(&crate::config::InferenceConfig) -> &String| {
        config
            .inference
            .as_ref()
            .map(field)
            .filter(|value| !value.is_empty())
            .cloned()
    };
    Ok(match key {
        "registry.index_url" => config.registry.index_url.clone(),
        SCOPES_ALLOW_KEY => config
            .registry
            .scopes
            .as_ref()
            .and_then(|scopes| scopes.allow.as_ref())
            .map(|allow| allow.join(",")),
        "inference.provider" => inference(|i| &i.provider),
        "inference.model" => inference(|i| &i.model),
        "inference.endpoint" => inference(|i| &i.endpoint),
        SPEND_MACHINE_KEY => config
            .spend
            .as_ref()
            .and_then(|spend| spend.machine_tokens_per_day)
            .map(|tokens| tokens.to_string()),
        _ => unreachable!("readable_keys should have rejected this key"),
    })
}

/// Prints [`config_value`] on stdout, or notes on stderr that the key is unset.
fn run_config_get(key: &str, global: bool) -> Result<(), CliError> {
    match config_value(key, global)? {
        Some(value) => capsule_runtime::report_println!("{value}"),
        None => {
            capsule_runtime::report_eprintln!("{key} is not set in {}", config_file_label(global)?)
        }
    }
    Ok(())
}

/// The entries of a comma-separated `registry.scopes.allow` value; an empty value is none.
fn scope_entries(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::test_env::{mode_of, set_mode, EnvGuard};

    const INDEX_URL: &str = "https://example.com/artifacts-index.json";

    #[test]
    fn set_scopes_allow_writes_the_list() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        run_config_set(SCOPES_ALLOW_KEY, "murmur, acme", true).expect("set should succeed");
        let allow = |config: MurConfig| config.registry.scopes.and_then(|scopes| scopes.allow);
        assert_eq!(
            allow(load_mur_config().unwrap()),
            Some(vec!["murmur".to_string(), "acme".to_string()])
        );
        run_config_set(SCOPES_ALLOW_KEY, "*", true).expect("set should succeed");
        assert_eq!(
            allow(load_mur_config().unwrap()),
            Some(vec!["*".to_string()])
        );
        run_config_set(SCOPES_ALLOW_KEY, "", true).expect("set should succeed");
        assert_eq!(allow(load_mur_config().unwrap()), Some(vec![]));
    }

    #[test]
    fn set_scopes_allow_refuses_an_entry_that_is_no_scope() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        let error = run_config_set(SCOPES_ALLOW_KEY, "murmur,local", true).expect_err("refused");
        assert_eq!(error.code, E_CFG_003);
        assert!(
            error
                .message
                .starts_with("registry.scopes.allow entry 2 is 'local'"),
            "{error:?}"
        );
        assert!(load_mur_config().unwrap().registry.scopes.is_none());
    }

    #[test]
    fn set_rejects_unknown_key() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        let err = run_config_set("nonsense.field", "value", false).expect_err("should reject");
        assert_eq!(err.code, E_CFG_002);
        assert!(!cwd.path().join(".murmur").join("config.yaml").exists());
    }

    /// The removed key is no key at all: `mur config set` refuses it like any other unknown one,
    /// and the list of supported keys does not offer it.
    #[test]
    fn set_refuses_the_removed_default_source_key() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        let key = crate::source::REMOVED_DEFAULT_KEY;
        let err = run_config_set(key, "official", true).expect_err("should reject");
        assert_eq!(err.code, E_CFG_002);
        let hint = err.hint.unwrap_or_default();
        assert!(hint.starts_with("supported keys: "), "{hint}");
        assert!(!hint.contains(key), "{hint}");
        assert!(!home.path().join(".murmur").exists());
    }

    #[test]
    fn set_writes_project_file_by_default() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        run_config_set("registry.index_url", INDEX_URL, false).expect("set should succeed");

        assert!(cwd.path().join(".murmur").join("config.yaml").exists());
        assert!(!home.path().join(".murmur").join("config.yaml").exists());

        let cfg = load_project_mur_config_if_exists()
            .expect("load")
            .expect("project config should exist");
        assert_eq!(cfg.registry.index_url.as_deref(), Some(INDEX_URL));
    }

    #[test]
    fn set_writes_global_file_with_g_flag() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        run_config_set("registry.index_url", INDEX_URL, true).expect("set should succeed");

        assert!(home.path().join(".murmur").join("config.yaml").exists());
        assert!(!cwd.path().join(".murmur").join("config.yaml").exists());
    }

    #[test]
    fn global_write_is_owner_only_even_when_home_and_file_were_wide() {
        use std::os::unix::fs::MetadataExt;

        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());
        let murmur = home.path().join(".murmur");
        let config = murmur.join("config.yaml");
        std::fs::create_dir(&murmur).unwrap();
        set_mode(&murmur, 0o755);
        std::fs::write(
            &config,
            "registry:\n  index_url: https://example.com/kept.json\ncredentials:\n  OTHER_KEY: keep-me\n",
        )
        .unwrap();
        set_mode(&config, 0o644);
        let inode = std::fs::metadata(&config).unwrap().ino();

        run_config_set("credentials.PROVIDER_KEY", "v", true).expect("set should succeed");

        assert_eq!(mode_of(&murmur), 0o700);
        assert_eq!(mode_of(&config), 0o600);
        assert_ne!(std::fs::metadata(&config).unwrap().ino(), inode);
        let cfg = load_mur_config().expect("load");
        assert_eq!(
            cfg.registry.index_url.as_deref(),
            Some("https://example.com/kept.json")
        );
        assert_eq!(cfg.credentials["OTHER_KEY"], "keep-me");
        assert_eq!(cfg.credentials["PROVIDER_KEY"], "v");
        let leftovers: Vec<_> = std::fs::read_dir(&murmur)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, vec![std::ffi::OsString::from("config.yaml")]);
    }

    #[test]
    fn project_write_sets_no_mode() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());
        let project = cwd.path().join(".murmur");
        std::fs::create_dir(&project).unwrap();
        set_mode(&project, 0o755);

        run_config_set("registry.index_url", INDEX_URL, false).expect("set should succeed");

        assert_eq!(mode_of(&project), 0o755);
        assert!(!home.path().join(".murmur").exists());
    }

    #[test]
    fn set_does_not_clobber_unrelated_keys() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        run_config_set("registry.index_url", INDEX_URL, false).expect("first set");
        run_config_set("inference.model", "claude-3-5-sonnet", false).expect("second set");

        let cfg = load_project_mur_config_if_exists()
            .expect("load")
            .expect("project config should exist");
        assert_eq!(cfg.registry.index_url.as_deref(), Some(INDEX_URL));
        assert_eq!(
            cfg.inference.as_ref().map(|i| i.model.as_str()),
            Some("claude-3-5-sonnet")
        );
    }

    #[test]
    fn credentials_set_writes_the_global_map_and_keeps_every_other_key() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        run_config_set("registry.index_url", INDEX_URL, true).expect("scalar");
        run_config_set("inference.model", "some-model", true).expect("scalar");
        run_config_set("credentials.PROVIDER_KEY", "first-value", true).expect("credential");
        run_config_set("credentials.OTHER_KEY", "other-value", true).expect("credential");
        run_config_set("credentials.PROVIDER_KEY", "second-value", true).expect("replace");

        let written =
            std::fs::read_to_string(home.path().join(".murmur").join("config.yaml")).unwrap();
        assert!(written.contains("credentials:"), "{written}");
        let cfg = load_mur_config().expect("load");
        assert_eq!(cfg.registry.index_url.as_deref(), Some(INDEX_URL));
        assert_eq!(
            cfg.inference.as_ref().map(|i| i.model.as_str()),
            Some("some-model")
        );
        assert_eq!(cfg.credentials.len(), 2);
        assert_eq!(cfg.credentials["PROVIDER_KEY"], "second-value");
        assert_eq!(cfg.credentials["OTHER_KEY"], "other-value");
        assert!(!cwd.path().join(".murmur").exists());
    }

    #[test]
    fn credentials_set_message_names_the_key_and_never_the_value() {
        let message = set_message("credentials.PROVIDER_KEY", true).unwrap();
        assert_eq!(
            message,
            "Set credentials.PROVIDER_KEY in ~/.murmur/config.yaml"
        );
    }

    #[test]
    fn credentials_without_global_are_refused_with_a_hint() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        let err = run_config_set("credentials.PROVIDER_KEY", "a-value", false)
            .expect_err("project-level credentials are refused");
        assert_eq!(err.code, E_CFG_002);
        let hint = err.hint.clone().unwrap_or_default();
        assert!(hint.contains("global config"), "{hint}");
        assert!(!err.to_string().contains("a-value"), "{err}");
        assert!(!cwd.path().join(".murmur").exists());
        assert!(!home.path().join(".murmur").exists());
    }

    #[test]
    fn credentials_name_outside_the_grammar_is_refused() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        for key in [
            "credentials.lower_key",
            "credentials.1LEADING_DIGIT",
            "credentials.",
            "credentials.HAS-DASH",
            "credentials.A.B",
        ] {
            let err = run_config_set(key, "a-value", true).expect_err(key);
            assert_eq!(err.code, E_CFG_002, "{key}");
        }
        assert!(!home.path().join(".murmur").exists());
    }

    #[test]
    fn credentials_note_is_printed_for_inference_api_key() {
        assert!(INFERENCE_API_KEY_NOTE.contains("credentials.<NAME>"));
        assert!(!INFERENCE_API_KEY_NOTE.contains('\n'));
        assert!(SUPPORTED_KEYS.contains(&"credentials.<NAME>"));
    }
    /// `HOME/.murmur/config.yaml`.
    fn global_file(home: &tempfile::TempDir) -> std::path::PathBuf {
        home.path().join(".murmur").join("config.yaml")
    }

    /// The file's bytes, or `None` when it is absent.
    fn bytes_of(path: &std::path::Path) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    #[test]
    fn spend_ceiling_is_written_read_back_and_replaced() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());
        let murmur = home.path().join(".murmur");
        std::fs::create_dir(&murmur).unwrap();
        std::fs::write(
            global_file(&home),
            format!("registry:\n  index_url: {INDEX_URL}\ncredentials:\n  OTHER_KEY: keep-me\n"),
        )
        .unwrap();

        run_config_set(SPEND_MACHINE_KEY, "20000000", true).expect("set");
        let cfg = load_mur_config().expect("load");
        assert_eq!(
            cfg.spend.and_then(|spend| spend.machine_tokens_per_day),
            Some(20_000_000)
        );
        assert_eq!(cfg.registry.index_url.as_deref(), Some(INDEX_URL));
        assert_eq!(cfg.credentials["OTHER_KEY"], "keep-me");
        assert_eq!(mode_of(&murmur), 0o700);
        assert_eq!(mode_of(&global_file(&home)), 0o600);
        assert_eq!(
            config_value(SPEND_MACHINE_KEY, true).unwrap().as_deref(),
            Some("20000000")
        );
        assert_eq!(
            set_message(SPEND_MACHINE_KEY, true).unwrap(),
            "Set spend.machine_tokens_per_day in ~/.murmur/config.yaml"
        );

        run_config_set(SPEND_MACHINE_KEY, "5000", true).expect("replace");
        assert_eq!(
            config_value(SPEND_MACHINE_KEY, true).unwrap().as_deref(),
            Some("5000")
        );
        assert!(!cwd.path().join(".murmur").exists());
    }

    #[test]
    fn spend_ceiling_in_the_project_file_leaves_the_global_file_alone() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        run_config_set(SPEND_MACHINE_KEY, "1000", false).expect("set");
        let project = load_project_mur_config_if_exists()
            .expect("load")
            .expect("project file written");
        assert_eq!(
            project.spend.and_then(|spend| spend.machine_tokens_per_day),
            Some(1000)
        );
        assert_eq!(
            config_value(SPEND_MACHINE_KEY, false).unwrap().as_deref(),
            Some("1000")
        );
        assert_eq!(config_value(SPEND_MACHINE_KEY, true).unwrap(), None);
        assert!(!home.path().join(".murmur").exists());
    }

    #[test]
    fn a_spend_ceiling_that_is_no_positive_whole_number_is_refused_and_nothing_is_written() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());
        let bad = [
            "abc",
            "1.5",
            "-5",
            "",
            "20 000 000",
            "+5",
            "0",
            "18446744073709551616",
        ];

        for value in bad {
            for global in [true, false] {
                let err = run_config_set(SPEND_MACHINE_KEY, value, global).expect_err(value);
                assert_eq!(err.code, E_CFG_006, "{value:?}");
                assert!(err.message.contains(SPEND_MACHINE_KEY), "{err:?}");
                assert!(err.message.contains(&format!("'{value}'")), "{err:?}");
                assert!(err.hint.unwrap_or_default().contains("20000000"));
            }
        }
        assert!(!home.path().join(".murmur").exists());
        assert!(!cwd.path().join(".murmur").exists());

        let murmur = home.path().join(".murmur");
        std::fs::create_dir(&murmur).unwrap();
        set_mode(&murmur, 0o755);
        std::fs::write(
            global_file(&home),
            "spend:\n  machine_tokens_per_day: 7\n# a comment a rewrite would drop\n",
        )
        .unwrap();
        set_mode(&global_file(&home), 0o644);
        let before = bytes_of(&global_file(&home));
        for value in bad {
            let err = run_config_set(SPEND_MACHINE_KEY, value, true).expect_err(value);
            assert_eq!(err.code, E_CFG_006);
            assert_eq!(bytes_of(&global_file(&home)), before, "{value:?}");
        }
        assert_eq!(mode_of(&murmur), 0o755);
        assert_eq!(mode_of(&global_file(&home)), 0o644);
        assert_eq!(
            config_value(SPEND_MACHINE_KEY, true).unwrap().as_deref(),
            Some("7")
        );
    }

    #[test]
    fn hand_edit_keys_are_refused_with_a_hint_naming_the_file_to_edit() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());
        let project = project_mur_config_path().unwrap().display().to_string();
        let cases: &[(&str, bool)] = &[
            ("registry.sources", false),
            ("registry.sources.0.repo", false),
            ("beta.enabled", false),
            ("beta", false),
            ("containment", false),
            ("host_paths", true),
            ("host_paths[0].path", true),
            ("cgroup.user_scope", true),
            ("cgroup", true),
            ("oauth", true),
            ("oauth.GOOGLE_CALENDAR_TOKEN.client_id", true),
        ];

        for &(key, global_only) in cases {
            for global in [true, false] {
                let expected_file = if global || global_only {
                    GLOBAL_CONFIG
                } else {
                    project.as_str()
                };
                for (verb, result) in [
                    ("set", run_config_set(key, "x", global).map(|_| None)),
                    ("get", config_value(key, global)),
                ] {
                    let err = result.expect_err(key);
                    assert_eq!(err.code, E_CFG_002, "{verb} {key}");
                    let expected_message = match verb {
                        "set" => format!("mur config set does not write {key}"),
                        _ => format!("mur config get does not read {key}"),
                    };
                    assert_eq!(err.message, expected_message);
                    let hint = err.hint.unwrap_or_default();
                    assert!(hint.contains("edit"), "{verb} {key}: {hint}");
                    assert!(
                        hint.contains(expected_file),
                        "{verb} {key} -g={global}: {hint}"
                    );
                    assert!(!hint.starts_with("supported keys:"), "{hint}");
                    if key.starts_with("beta") {
                        let command = if verb == "set" {
                            "mur beta enable"
                        } else {
                            "mur beta list"
                        };
                        assert!(hint.contains(command), "{hint}");
                    }
                }
            }
        }
        assert!(!home.path().join(".murmur").exists());
        assert!(!cwd.path().join(".murmur").exists());
    }

    #[test]
    fn get_reads_every_key_kind_and_never_prints_a_secret() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        for key in readable_keys() {
            assert_eq!(config_value(key, true).unwrap(), None, "{key}");
            assert_eq!(config_value(key, false).unwrap(), None, "{key}");
        }
        assert!(!home.path().join(".murmur").exists());
        assert!(!cwd.path().join(".murmur").exists());

        run_config_set("registry.index_url", INDEX_URL, true).unwrap();
        run_config_set("inference.provider", "openai", true).unwrap();
        run_config_set("inference.model", "some-model", true).unwrap();
        run_config_set("inference.endpoint", "", true).unwrap();
        run_config_set(SCOPES_ALLOW_KEY, "murmur, acme", true).unwrap();
        let get = |key| config_value(key, true).unwrap();
        assert_eq!(get("registry.index_url").as_deref(), Some(INDEX_URL));
        assert_eq!(get("inference.provider").as_deref(), Some("openai"));
        assert_eq!(get("inference.model").as_deref(), Some("some-model"));
        assert_eq!(get("inference.endpoint"), None, "an empty string is unset");
        let scopes = get(SCOPES_ALLOW_KEY).expect("scopes set");
        assert_eq!(scopes, "murmur,acme");
        run_config_set(SCOPES_ALLOW_KEY, &scopes, true).unwrap();
        assert_eq!(get(SCOPES_ALLOW_KEY).as_deref(), Some("murmur,acme"));
        run_config_set(SCOPES_ALLOW_KEY, "*", true).unwrap();
        assert_eq!(get(SCOPES_ALLOW_KEY).as_deref(), Some("*"));
        run_config_set(SCOPES_ALLOW_KEY, "", true).unwrap();
        assert_eq!(get(SCOPES_ALLOW_KEY).as_deref(), Some(""));

        run_config_set("credentials.SOME_KEY", "secret-credential-value", true).unwrap();
        run_config_set("inference.api_key", "secret-api-key-value", true).unwrap();
        run_config_set("inference.api_key", "secret-project-value", false).unwrap();
        for (key, global, secret) in [
            ("credentials.SOME_KEY", true, "secret-credential-value"),
            ("credentials.SOME_KEY", false, "secret-credential-value"),
            ("inference.api_key", true, "secret-api-key-value"),
            ("inference.api_key", false, "secret-project-value"),
        ] {
            let err = config_value(key, global).expect_err(key);
            assert_eq!(err.code, E_CFG_002);
            assert_eq!(err.message, format!("mur config get does not print {key}"));
            let shown = format!("{err} {err:?}");
            assert!(!shown.contains(secret), "{shown}");
            let hint = err.hint.unwrap_or_default();
            assert!(hint.contains("secret"), "{hint}");
            let file = if global || key.starts_with(CREDENTIALS_PREFIX) {
                GLOBAL_CONFIG.to_string()
            } else {
                project_mur_config_path().unwrap().display().to_string()
            };
            assert!(hint.contains(&file), "{hint}");
        }

        let err = config_value("nonsense.field", true).expect_err("unknown");
        assert_eq!(err.code, E_CFG_002);
        let hint = err.hint.unwrap_or_default();
        assert!(hint.starts_with("supported keys: "), "{hint}");
        assert!(hint.contains(SPEND_MACHINE_KEY), "{hint}");
        assert!(!hint.contains("inference.api_key"), "{hint}");
        assert!(!hint.contains("credentials"), "{hint}");
    }

    #[test]
    fn get_changes_no_file_or_mode() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());
        let murmur = home.path().join(".murmur");
        std::fs::create_dir(&murmur).unwrap();
        set_mode(&murmur, 0o755);
        std::fs::write(
            global_file(&home),
            "spend:\n  machine_tokens_per_day: 9\n# kept\n",
        )
        .unwrap();
        set_mode(&global_file(&home), 0o644);
        let before = bytes_of(&global_file(&home));

        run_config_get(SPEND_MACHINE_KEY, true).unwrap();
        run_config_get("inference.model", true).unwrap();
        assert!(run_config_get("credentials.SOME_KEY", true).is_err());

        assert_eq!(bytes_of(&global_file(&home)), before);
        assert_eq!(mode_of(&murmur), 0o755);
        assert_eq!(mode_of(&global_file(&home)), 0o644);
        assert!(!cwd.path().join(".murmur").exists());
    }

    #[test]
    fn spend_section_and_other_spend_keys_are_unknown_keys() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        for key in ["spend", "spend.other", "spend.machine_tokens_per_day.x"] {
            for global in [true, false] {
                let err = run_config_set(key, "5", global).expect_err(key);
                assert_eq!(err.code, E_CFG_002);
                assert_eq!(err.message, format!("unsupported config key '{key}'"));
                let hint = err.hint.unwrap_or_default();
                assert!(hint.starts_with("supported keys: "), "{hint}");
                let err = config_value(key, global).expect_err(key);
                assert_eq!(err.message, format!("unsupported config key '{key}'"));
            }
        }
        assert!(!home.path().join(".murmur").exists());
        assert!(!cwd.path().join(".murmur").exists());
    }

    /// A value `mur config set` accepts for each [`SUPPORTED_KEYS`] entry. A key added to the list
    /// without one fails [`every_supported_key_is_accepted_and_listed_in_the_hint`].
    fn sample_value(key: &str) -> &'static str {
        match key {
            "registry.index_url" => INDEX_URL,
            SCOPES_ALLOW_KEY => "murmur,acme",
            "inference.provider" => "openai",
            "inference.model" | "inference.api_key" | "inference.endpoint" => "x",
            SPEND_MACHINE_KEY => "20000000",
            _ => panic!("give {key} a sample value"),
        }
    }

    #[test]
    fn every_supported_key_is_accepted_and_listed_in_the_hint() {
        let home = tempfile::tempdir().expect("home");
        let cwd = tempfile::tempdir().expect("cwd");
        let _guard = EnvGuard::set_up(home.path(), cwd.path());

        for &key in SUPPORTED_KEYS {
            if key == "credentials.<NAME>" {
                run_config_set("credentials.SOME_KEY", "v", true).expect(key);
            } else {
                run_config_set(key, sample_value(key), true).expect(key);
                run_config_set(key, sample_value(key), false).expect(key);
            }
        }

        let hint = run_config_set("nonsense.field", "x", true)
            .expect_err("unknown")
            .hint
            .unwrap_or_default();
        assert!(hint.starts_with("supported keys: "), "{hint}");
        for key in SUPPORTED_KEYS {
            assert!(hint.contains(key), "{key} missing from: {hint}");
        }
    }

    /// Every key path `serde` writes for `value`; a sequence is one leaf at its path, each
    /// `credentials` entry is its own `credentials.<NAME>` path, and `oauth` is one leaf, since
    /// `MurConfig` holds it as raw YAML.
    fn key_paths(value: &serde_norway::Value, prefix: &str, paths: &mut Vec<String>) {
        match value {
            serde_norway::Value::Mapping(mapping) => {
                for (key, child) in mapping {
                    let key = key.as_str().expect("string key");
                    let path = if prefix.is_empty() {
                        key.to_string()
                    } else {
                        format!("{prefix}.{key}")
                    };
                    if path == "oauth" {
                        paths.push(path);
                        continue;
                    }
                    key_paths(child, &path, paths);
                }
            }
            _ => paths.push(prefix.to_string()),
        }
    }

    /// Fails to compile when `MurConfig` or a section gains a field, since no literal here uses
    /// `..Default::default()`; once the field is filled in, fails until its key is settable
    /// ([`SUPPORTED_KEYS`]), edited by hand ([`HAND_EDIT_KEYS`]), or the removed `registry.default`.
    #[test]
    fn every_config_key_is_settable_or_refused_as_hand_edit_only() {
        use crate::config::{
            BetaConfig, CgroupConfig, InferenceConfig, RegistryConfig, SourceConfig, SpendConfig,
        };
        use serde_norway::Value;

        let text = |value: &str| Some(Value::String(value.to_string()));
        let config = MurConfig {
            registry: RegistryConfig {
                removed_default: text("official"),
                sources: vec![SourceConfig {
                    repo: Some("acme/artifacts".to_string()),
                    token: Some("${GITHUB_TOKEN}".to_string()),
                    name: text("acme"),
                    removed_type: text("github"),
                    url: text("https://example.com"),
                }],
                scopes: Some(ScopesConfig {
                    allow: Some(vec!["murmur".to_string()]),
                }),
                index_url: Some(INDEX_URL.to_string()),
            },
            inference: Some(InferenceConfig {
                provider: "openai".to_string(),
                model: "some-model".to_string(),
                api_key: "${SOME_KEY}".to_string(),
                endpoint: "https://example.com/v1".to_string(),
            }),
            beta: BetaConfig {
                enabled: vec!["mur-new".to_string()],
            },
            containment: Some(murmur_artifact::ContainmentClass::Scoped),
            credentials: [("SOME_KEY".to_string(), "v".to_string())].into(),
            spend: Some(SpendConfig {
                machine_tokens_per_day: Some(1),
            }),
            host_paths: Some(vec![capsule_runtime::host_paths::HostPathEntry {
                path: Some("~/src".to_string()),
                access: Some("read".to_string()),
            }]),
            cgroup: Some(CgroupConfig {
                user_scope: Some("mur.scope".to_string()),
            }),
            oauth: Some(
                serde_norway::from_str(
                    "GOOGLE_CALENDAR_TOKEN: {token_url: https://example.com/token, client_id: c}",
                )
                .expect("oauth"),
            ),
        };
        let mut paths = Vec::new();
        key_paths(
            &serde_norway::to_value(&config).expect("serialise"),
            "",
            &mut paths,
        );

        for path in &paths {
            let classified = SUPPORTED_KEYS.contains(&path.as_str())
                || path
                    .strip_prefix(CREDENTIALS_PREFIX)
                    .is_some_and(is_valid_credential_name)
                || HAND_EDIT_KEYS.iter().any(|entry| entry.key == path)
                || path == crate::source::REMOVED_DEFAULT_KEY;
            assert!(
                classified,
                "config key {path} is neither in SUPPORTED_KEYS nor in HAND_EDIT_KEYS"
            );
        }
        for key in SUPPORTED_KEYS
            .iter()
            .copied()
            .filter(|key| *key != "credentials.<NAME>")
            .chain(HAND_EDIT_KEYS.iter().map(|entry| entry.key))
        {
            assert!(
                paths.iter().any(|path| path == key),
                "{key} is no config key"
            );
        }
    }
}
