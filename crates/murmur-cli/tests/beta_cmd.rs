//! `mur beta enable`, `disable` and `list` on a build that includes every beta feature: a name no
//! build defines is refused as a usage error and leaves the config alone, a known name is saved
//! once, a former beta feature's name is accepted and never saved, and the list names every known
//! feature and no former one.
#![cfg(all(feature = "beta-mur-new", feature = "beta-mur-topology"))]

use std::{fs, path::Path};

use assert_cmd::Command;

const KNOWN: [&str; 2] = ["mur-new", "mur-topology"];

/// One `mur beta …` invocation and what it must leave behind.
struct Step {
    args: &'static [&'static str],
    code: i32,
    /// Strings stderr must contain: for a refusal, the suggestion and the known names.
    stderr_has: &'static [&'static str],
    /// `beta.enabled` afterwards, or `None` when the config file must be byte-for-byte unchanged.
    enabled_after: Option<&'static [&'static str]>,
}

struct Case {
    name: &'static str,
    /// The global config written before the first step, or `None` for no file.
    config: Option<&'static str>,
    steps: &'static [Step],
}

const CASES: &[Case] = &[
    Case {
        name: "names no build defines are refused",
        config: Some("beta:\n  enabled: []\n"),
        steps: &[
            Step {
                args: &["beta", "enable", "totally-bogus-xyz"],
                code: 2,
                stderr_has: &["totally-bogus-xyz", "mur-new", "mur-topology"],
                enabled_after: None,
            },
            Step {
                args: &["beta", "enable", "deploy"],
                code: 2,
                stderr_has: &["deploy", "mur-new", "mur-topology"],
                enabled_after: None,
            },
            Step {
                args: &["beta", "enable", "new"],
                code: 2,
                stderr_has: &["'mur-new'", "mur-topology"],
                enabled_after: None,
            },
            Step {
                args: &["beta", "enable", "topology"],
                code: 2,
                stderr_has: &["'mur-topology'", "mur-new"],
                enabled_after: None,
            },
        ],
    },
    Case {
        name: "disable refuses an unknown name unless an older mur saved it",
        config: Some("beta:\n  enabled:\n  - deploy\n"),
        steps: &[
            Step {
                args: &["beta", "disable", "never-enabled"],
                code: 2,
                stderr_has: &["never-enabled", "mur-new", "mur-topology"],
                enabled_after: None,
            },
            Step {
                args: &["beta", "disable", "deploy"],
                code: 0,
                stderr_has: &[],
                enabled_after: Some(&[]),
            },
        ],
    },
    Case {
        name: "a known name is saved once and removed once",
        config: None,
        steps: &[
            Step {
                args: &["beta", "enable", "mur-topology"],
                code: 0,
                stderr_has: &[],
                enabled_after: Some(&["mur-topology"]),
            },
            Step {
                args: &["beta", "enable", "mur-topology"],
                code: 0,
                stderr_has: &[],
                enabled_after: Some(&["mur-topology"]),
            },
            Step {
                args: &["beta", "disable", "mur-topology"],
                code: 0,
                stderr_has: &[],
                enabled_after: Some(&[]),
            },
            Step {
                args: &["beta", "disable", "mur-topology"],
                code: 0,
                stderr_has: &[],
                enabled_after: Some(&[]),
            },
        ],
    },
    Case {
        name: "a former beta feature is accepted and never saved",
        config: None,
        steps: &[Step {
            args: &["beta", "enable", "mur-deploy"],
            code: 0,
            stderr_has: &[],
            enabled_after: None,
        }],
    },
    Case {
        name: "a saved former beta feature changes nothing until disable removes it",
        config: Some("beta:\n  enabled:\n  - mur-deploy\n"),
        steps: &[
            Step {
                args: &["beta", "enable", "mur-deploy"],
                code: 0,
                stderr_has: &[],
                enabled_after: None,
            },
            Step {
                args: &["beta", "list"],
                code: 0,
                stderr_has: &[],
                enabled_after: None,
            },
            Step {
                args: &["beta", "disable", "mur-deploy"],
                code: 0,
                stderr_has: &[],
                enabled_after: Some(&[]),
            },
            Step {
                args: &["beta", "disable", "mur-deploy"],
                code: 0,
                stderr_has: &[],
                enabled_after: None,
            },
        ],
    },
];

fn config_path(home: &Path) -> std::path::PathBuf {
    home.join(".murmur").join("config.yaml")
}

fn mur(home: &Path, args: &[&str]) -> std::process::Output {
    Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home)
        .current_dir(home)
        .args(args)
        .output()
        .unwrap()
}

fn saved_beta_names(home: &Path) -> Vec<String> {
    let text = fs::read_to_string(config_path(home)).unwrap_or_default();
    let value: serde_norway::Value = serde_norway::from_str(&text).unwrap_or_default();
    value
        .get("beta")
        .and_then(|beta| beta.get("enabled"))
        .and_then(|enabled| enabled.as_sequence())
        .map(|names| {
            names
                .iter()
                .filter_map(|name| name.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[test]
fn beta_names_are_checked_against_every_known_feature() {
    for case in CASES {
        let home = tempfile::tempdir().unwrap();
        if let Some(config) = case.config {
            fs::create_dir_all(home.path().join(".murmur")).unwrap();
            fs::write(config_path(home.path()), config).unwrap();
        }
        for step in case.steps {
            let before = fs::read(config_path(home.path())).ok();
            let out = mur(home.path(), step.args);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let label = format!("{}: mur {}", case.name, step.args.join(" "));
            assert_eq!(out.status.code(), Some(step.code), "{label}: {stderr}");
            for needle in step.stderr_has {
                assert!(stderr.contains(needle), "{label}: {needle} not in {stderr}");
            }
            match step.enabled_after {
                None => assert_eq!(
                    fs::read(config_path(home.path())).ok(),
                    before,
                    "{label} changed the config"
                ),
                Some(names) => assert_eq!(saved_beta_names(home.path()), names, "{label}"),
            }
        }
    }

    // The list names every known feature as built in, only the enabled one as enabled, and no
    // former beta feature.
    let home = tempfile::tempdir().unwrap();
    assert_eq!(
        mur(home.path(), &["beta", "enable", "mur-topology"])
            .status
            .code(),
        Some(0)
    );
    let out = mur(home.path(), &["beta", "list"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    for name in KNOWN {
        let line = stdout
            .lines()
            .find(|line| line.split_whitespace().next() == Some(name))
            .unwrap_or_else(|| panic!("no line for {name}: {stdout}"));
        let words: Vec<&str> = line.split_whitespace().collect();
        assert_eq!(&words[1..3], ["built", "in"], "{line}");
        let state = if name == "mur-topology" {
            "enabled"
        } else {
            "disabled"
        };
        assert_eq!(words[3], state, "{line}");
    }
    assert!(
        !stdout
            .lines()
            .any(|line| line.split_whitespace().next() == Some("mur-deploy")),
        "{stdout}"
    );
}
