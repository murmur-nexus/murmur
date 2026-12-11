//! Every beta feature any build of `mur` defines, and the refusal printed for a command whose
//! feature this build lacks or the user has not enabled.
//!
//! A beta feature is a Cargo feature `beta-<name>` (compiled in or not) plus a runtime flag
//! `<name>` the user saves with `mur beta enable <name>`. [`KNOWN_BETA_FEATURES`] lists every one
//! whatever this build includes, so a message about a feature this build lacks can still name it.
//! A new beta feature adds one row there, its `beta-<name>` Cargo feature to
//! `crates/murmur-cli/Cargo.toml` (and to `beta-all`), and its top-level subcommands to the row's
//! `commands`, which the pre-parse gate in `main.rs` refuses until the flag is enabled.
//!
//! A feature that leaves beta moves from [`KNOWN_BETA_FEATURES`] to [`GRADUATED_BETA_FEATURES`],
//! which only `mur beta enable` and `mur beta disable` read, so a saved or scripted name keeps
//! working while the gate, `mur beta list` and the Cargo-feature checks no longer see it.

use std::ffi::OsString;

/// One beta feature, known to every build of `mur`.
#[derive(Debug)]
pub struct BetaFeature {
    /// The runtime flag saved under `beta.enabled`, e.g. `mur-topology`.
    pub name: &'static str,
    /// The Cargo feature a build needs to include it, e.g. `beta-mur-topology`.
    pub cargo_feature: &'static str,
    pub description: &'static str,
    /// The top-level subcommands it owns whole; refused before parsing until it is built and
    /// enabled. Empty for a feature that only adds a form to a command every build has.
    pub commands: &'static [&'static str],
    /// Whether this build includes it: `cfg!(feature = <cargo_feature>)`.
    pub built: bool,
}

static KNOWN_BETA_FEATURES: &[BetaFeature] = &[
    BetaFeature {
        name: "mur-new",
        cargo_feature: "beta-mur-new",
        description: "LLM-powered manifest generation from a task description",
        // `mur new --roster` is in every build; `main.rs` refuses the task form itself.
        commands: &[],
        built: cfg!(feature = "beta-mur-new"),
    },
    BetaFeature {
        name: "mur-topology",
        cargo_feature: "beta-mur-topology",
        description: "Capsule session graph viewer — requires a running Grafana Tempo OTel backend",
        commands: &["topology"],
        built: cfg!(feature = "beta-mur-topology"),
    },
];

/// A former beta feature whose commands are now in every build of `mur`.
#[derive(Debug)]
pub struct GraduatedFeature {
    /// The runtime flag it was saved under in `beta.enabled`.
    pub name: &'static str,
    /// The commands it gated, as a phrase for a sentence, e.g. "`mur deploy` and `mur destroy`".
    pub commands: &'static str,
}

/// Every former beta feature. A config holding one of these names loads as before and the entry
/// changes nothing; `mur beta enable` accepts the name without saving it, and `mur beta disable`
/// removes it.
static GRADUATED_BETA_FEATURES: &[GraduatedFeature] = &[GraduatedFeature {
    name: "mur-deploy",
    commands: "`mur deploy` and `mur destroy`",
}];

/// The former beta feature whose runtime flag was `name`.
pub fn find_graduated_feature(name: &str) -> Option<&'static GraduatedFeature> {
    GRADUATED_BETA_FEATURES
        .iter()
        .find(|feature| feature.name == name)
}

/// Every beta feature any build defines, built into this one or not.
pub fn known_beta_features() -> &'static [BetaFeature] {
    KNOWN_BETA_FEATURES
}

/// The beta feature whose runtime flag is `name`.
pub fn find_beta_feature(name: &str) -> Option<&'static BetaFeature> {
    KNOWN_BETA_FEATURES
        .iter()
        .find(|feature| feature.name == name)
}

/// The known feature to suggest for `name`: `mur-<name>` when that is known, else the one at
/// the least edit distance, the first in table order on a tie.
pub fn closest_beta_feature(name: &str) -> &'static BetaFeature {
    find_beta_feature(&format!("mur-{name}")).unwrap_or_else(|| {
        KNOWN_BETA_FEATURES
            .iter()
            .min_by_key(|feature| {
                murmur_artifact::unknown_manifest_keys::edit_distance(name, feature.name)
            })
            .expect("the beta table is not empty")
    })
}

/// The last release of `mur` built without beta features: every release after it includes all
/// of them. Fixed rather than derived from `CARGO_PKG_VERSION`, which names this build, not the
/// first release that shipped them.
const LAST_RELEASE_WITHOUT_BETA: &str = "0.14.0";

/// What a person needs to run `feature` when this build does not include it, as a clause that
/// follows a semicolon or ends a sentence. A default build includes every beta feature, so the
/// only builds without one are a `--no-default-features` build and a release up to
/// [`LAST_RELEASE_WITHOUT_BETA`].
pub fn build_route(feature: &BetaFeature) -> String {
    format!(
        "this mur was built without its `{}` Cargo feature, which every default build includes: \
         install a release after {LAST_RELEASE_WITHOUT_BETA} \
         (`curl -fsSL https://install.murmur.rs | sh` or `cargo install murmur-cli`), \
         or rebuild without `--no-default-features`",
        feature.cargo_feature
    )
}

/// Why a beta command is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BetaRefusal {
    /// This build includes the feature, and its flag is not enabled.
    NotEnabled,
    /// This build does not include the feature.
    NotBuilt,
}

/// The `error:` and `hint:` lines refusing `subject` (e.g. "`mur deploy`"), which belongs to
/// `feature`. `aside`, when given, is appended to the hint after a semicolon.
pub fn render_refusal(
    subject: &str,
    feature: &BetaFeature,
    refusal: BetaRefusal,
    aside: Option<&str>,
) -> String {
    let name = feature.name;
    let (state, hint) = match refusal {
        BetaRefusal::NotEnabled => (
            "which is not enabled",
            format!("run `mur beta enable {name}` to enable it"),
        ),
        BetaRefusal::NotBuilt => (
            "which this build of mur does not include",
            format!(
                "{}; then run `mur beta enable {name}`",
                build_route(feature)
            ),
        ),
    };
    let aside = aside.map(|aside| format!("; {aside}")).unwrap_or_default();
    format!("error: {subject} belongs to the beta feature {name}, {state}\n  hint: {hint}{aside}")
}

/// The top-level subcommand `args` (the whole argument vector) invokes, and the beta feature
/// that owns it whole. The subcommand is `args[1]`, or `args[2]` after `help`; `mur` has no global
/// flags, so an `args[1]` starting with `-` invokes none.
pub fn gated_command(args: &[OsString]) -> Option<(&str, &'static BetaFeature)> {
    let first = args.get(1)?.to_str()?;
    let command = if first == "help" {
        args.get(2)?.to_str()?
    } else {
        first
    };
    if command.starts_with('-') {
        return None;
    }
    KNOWN_BETA_FEATURES
        .iter()
        .find(|feature| feature.commands.contains(&command))
        .map(|feature| (command, feature))
}

/// Whether the invocation `args` can print the top-level command list or `mur new`'s help, the
/// only output that hiding a disabled beta command changes: `args[1]` is absent, starts with `-`,
/// is `help` or `new`, or names no subcommand of `cli` (a typo, answered with usage). Any other
/// invocation parses the command tree unchanged, without reading the config for it.
#[cfg(any(feature = "beta-mur-new", feature = "beta-mur-topology"))]
pub fn can_print_command_list(cli: &clap::Command, args: &[OsString]) -> bool {
    let Some(first) = args.get(1) else {
        return true;
    };
    let Some(first) = first.to_str() else {
        return true;
    };
    first.starts_with('-')
        || first == "help"
        || first == "new"
        || cli.find_subcommand(first).is_none()
}

#[cfg(test)]
mod tests {
    /// The `[features]` table of `crates/murmur-cli/Cargo.toml` as `(name, enabled features)`,
    /// one entry per `name = [ … ]` line; comments and other tables are skipped.
    fn cargo_features() -> Vec<(String, Vec<String>)> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
        let text = std::fs::read_to_string(path).expect("read murmur-cli's Cargo.toml");
        let mut in_features = false;
        let mut features = Vec::new();
        for line in text.lines() {
            let line = line.trim();
            if line.starts_with('[') {
                in_features = line == "[features]";
                continue;
            }
            if !in_features || line.is_empty() || line.starts_with('#') {
                continue;
            }
            let (name, list) = line
                .split_once('=')
                .unwrap_or_else(|| panic!("a [features] line without '=': {line}"));
            let list = list.trim();
            let inner = list
                .strip_prefix('[')
                .and_then(|rest| rest.strip_suffix(']'))
                .unwrap_or_else(|| {
                    panic!("feature {} is not a one-line list: {list}", name.trim())
                });
            let enabled = inner
                .split(',')
                .map(|item| item.trim().trim_matches('"').to_string())
                .filter(|item| !item.is_empty())
                .collect();
            features.push((name.trim().to_string(), enabled));
        }
        features
    }

    #[test]
    fn beta_features_are_all_in_beta_all() {
        let features = cargo_features();
        let beta_all = features
            .iter()
            .find(|(name, _)| name == "beta-all")
            .map(|(_, enabled)| enabled.clone())
            .expect("crates/murmur-cli/Cargo.toml defines no beta-all feature");
        let beta: Vec<&String> = features
            .iter()
            .map(|(name, _)| name)
            .filter(|name| name.starts_with("beta-") && *name != "beta-all")
            .collect();
        assert!(!beta.is_empty(), "no beta-* feature found in [features]");
        let default = features
            .iter()
            .find(|(name, _)| name == "default")
            .map(|(_, enabled)| enabled.clone())
            .unwrap_or_default();
        assert!(
            default.iter().any(|name| name == "beta-all"),
            "the default feature list in crates/murmur-cli/Cargo.toml does not enable beta-all \
             (it is {default:?}); release builds and `cargo install murmur-cli` pass no features \
             and take their beta features from default"
        );
        for name in beta {
            assert!(
                beta_all.contains(name),
                "beta feature {name} is not in beta-all's list in crates/murmur-cli/Cargo.toml; \
                 add it there so CI builds and tests it"
            );
        }
    }

    /// Every `beta-<x>` Cargo feature has exactly one row, every row's Cargo feature exists, and
    /// a `beta-all` build includes every row.
    #[test]
    fn beta_features_in_beta_all_register_themselves() {
        let features = cargo_features();
        let table = super::known_beta_features();
        for (name, _) in &features {
            if !name.starts_with("beta-") || name == "beta-all" {
                continue;
            }
            let rows = table.iter().filter(|row| row.cargo_feature == name).count();
            assert_eq!(
                rows, 1,
                "Cargo feature {name} has {rows} rows in KNOWN_BETA_FEATURES; add exactly one"
            );
        }
        for row in table {
            assert!(
                features.iter().any(|(name, _)| name == row.cargo_feature),
                "beta feature {} names Cargo feature {}, which [features] does not define",
                row.name,
                row.cargo_feature
            );
            if cfg!(feature = "beta-all") {
                assert!(row.built, "a beta-all build does not include {}", row.name);
            }
        }
    }
}
