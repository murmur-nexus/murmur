use clap::Subcommand;

use crate::{
    beta::{
        build_route, closest_beta_feature, find_beta_feature, find_graduated_feature,
        known_beta_features, BetaFeature,
    },
    config::{load_effective_mur_config, load_mur_config, save_mur_config},
    error::CliError,
};

#[derive(Debug, Subcommand)]
pub enum BetaCommand {
    /// List every beta feature, whether this build includes it, and whether it is enabled
    List,
    /// Enable a beta feature
    Enable {
        /// Feature name
        feature: String,
    },
    /// Disable a beta feature
    Disable {
        /// Feature name
        feature: String,
    },
}

pub fn run_beta(command: &BetaCommand) -> Result<(), CliError> {
    match command {
        BetaCommand::List => run_beta_list(),
        BetaCommand::Enable { feature } => run_beta_enable(feature),
        BetaCommand::Disable { feature } => run_beta_disable(feature),
    }
}

fn run_beta_list() -> Result<(), CliError> {
    let config = load_effective_mur_config()?;
    let features = known_beta_features();

    capsule_runtime::report_println!("Beta features:\n");
    for f in features {
        let saved = config.beta.is_enabled(f.name);
        let (build, state) = match (f.built, saved) {
            (true, true) => ("built in", "enabled"),
            (true, false) => ("built in", "disabled"),
            (false, true) => ("not built", "saved"),
            (false, false) => ("not built", "not saved"),
        };
        capsule_runtime::report_println!(
            "  {:<14} {:<10} {:<10} {}",
            f.name,
            build,
            state,
            f.description
        );
    }
    let missing: Vec<&BetaFeature> = features.iter().filter(|f| !f.built).collect();
    if !missing.is_empty() {
        capsule_runtime::report_println!("\nThis build of mur does not include:");
        for f in missing {
            capsule_runtime::report_println!("  {}: {}", f.name, build_route(f));
        }
    }
    capsule_runtime::report_println!(
        "\nUse `mur beta enable <name>` or `mur beta disable <name>` to opt in or out."
    );
    Ok(())
}

/// Refuses `name`, which no build of mur defines, as a usage error of `mur beta <action>`, naming
/// the closest known name and every known name.
fn unknown_feature(action: &str, name: &str) -> ! {
    let known: Vec<&str> = known_beta_features().iter().map(|f| f.name).collect();
    crate::subcommand_usage_error(
        &["beta", action],
        clap::error::ErrorKind::InvalidValue,
        &format!(
            "'{name}' is not a beta feature of mur\n\n  \
             tip: did you mean '{}'?\n  \
             known beta features: {}",
            closest_beta_feature(name).name,
            known.join(", ")
        ),
    )
}

fn run_beta_enable(name: &str) -> Result<(), CliError> {
    if let Some(graduated) = find_graduated_feature(name) {
        capsule_runtime::report_println!(
            "'{name}' is no longer a beta feature: {} are part of every build of mur, so there \
             is nothing to enable.",
            graduated.commands
        );
        return Ok(());
    }
    let Some(feature) = find_beta_feature(name) else {
        unknown_feature("enable", name)
    };
    let mut config = load_mur_config()?;
    let added = config.beta.enable(name);
    if added {
        save_mur_config(&config)?;
    }
    if feature.built {
        if added {
            capsule_runtime::report_println!("Beta feature '{name}' enabled.");
        } else {
            capsule_runtime::report_println!("Beta feature '{name}' is already enabled.");
        }
    } else {
        let saved = if added {
            format!("Saved beta feature '{name}'")
        } else {
            format!("Beta feature '{name}' is already saved")
        };
        capsule_runtime::report_println!(
            "{saved}, but this build of mur does not include it, so it has no effect here: {}.",
            build_route(feature)
        );
    }
    Ok(())
}

fn run_beta_disable(name: &str) -> Result<(), CliError> {
    let feature = find_beta_feature(name);
    let mut config = load_mur_config()?;
    let removed = config.beta.disable(name);
    if removed {
        save_mur_config(&config)?;
    }
    if let Some(graduated) = find_graduated_feature(name) {
        let done = if removed {
            "removed it from the saved beta features"
        } else {
            "there is nothing to disable"
        };
        capsule_runtime::report_println!(
            "'{name}' is no longer a beta feature: {} are part of every build of mur; {done}.",
            graduated.commands
        );
        return Ok(());
    }
    match (feature, removed) {
        (None, false) => unknown_feature("disable", name),
        (None, true) => capsule_runtime::report_println!(
            "Removed '{name}', which is not a beta feature of mur, from the saved beta features."
        ),
        (Some(f), true) if f.built => {
            capsule_runtime::report_println!("Beta feature '{name}' disabled.")
        }
        (Some(f), false) if f.built => {
            capsule_runtime::report_println!("Beta feature '{name}' is already disabled.")
        }
        (Some(_), true) => capsule_runtime::report_println!(
            "Removed '{name}' from the saved beta features; this build of mur does not include it."
        ),
        (Some(_), false) => capsule_runtime::report_println!(
            "Beta feature '{name}' is not saved; this build of mur does not include it."
        ),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::config::BetaConfig;

    #[test]
    fn beta_config_enable_is_idempotent() {
        let mut cfg = BetaConfig::default();
        assert!(cfg.enable("x"));
        assert!(!cfg.enable("x"));
        assert_eq!(cfg.enabled.len(), 1);
    }

    #[test]
    fn beta_config_disable_is_idempotent() {
        let mut cfg = BetaConfig::default();
        assert!(!cfg.disable("x"));
    }

    #[test]
    fn beta_config_enable_then_disable() {
        let mut cfg = BetaConfig::default();
        cfg.enable("x");
        assert!(cfg.is_enabled("x"));
        cfg.disable("x");
        assert!(!cfg.is_enabled("x"));
    }

    #[test]
    fn beta_config_roundtrips_via_yaml() {
        use crate::config::MurConfig;
        let mut cfg = MurConfig::default();
        cfg.beta.enabled = vec!["foo".to_string(), "bar".to_string()];
        let s = serde_norway::to_string(&cfg).unwrap();
        assert!(s.contains("beta:"), "expected beta: key in YAML output");
        assert!(
            s.contains("foo") && s.contains("bar"),
            "expected enabled list"
        );
        let back: MurConfig = serde_norway::from_str(&s).unwrap();
        assert_eq!(back.beta.enabled, vec!["foo", "bar"]);
    }

    #[test]
    fn mur_config_beta_field_defaults_when_absent() {
        use crate::config::MurConfig;
        let yaml_str = r#"
registry:
  default: official
  sources:
    - name: official
      type: github
      repo: example/artifacts
inference:
  provider: anthropic
  model: claude-3-5-sonnet-20241022
  api_key: sk-test
  endpoint: ""
"#;
        let cfg: MurConfig = serde_norway::from_str(yaml_str).unwrap();
        assert!(cfg.beta.enabled.is_empty());
        assert_eq!(
            cfg.inference.as_ref().map(|i| i.provider.as_str()),
            Some("anthropic")
        );
    }
}
