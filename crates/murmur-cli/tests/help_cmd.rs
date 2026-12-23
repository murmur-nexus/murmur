//! `mur --help`: every command it lists carries a description.

use assert_cmd::Command;
use tempfile::TempDir;

fn mur(home: &TempDir, args: &[&str]) -> String {
    let output = Command::cargo_bin("mur")
        .unwrap()
        .env("HOME", home.path())
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// The commands of the Commands section as (name, description). A command line is indented two
/// spaces; a description that wraps continues on a line indented deeper.
fn listed_commands(help: &str) -> Vec<(String, String)> {
    help.lines()
        .skip_while(|line| *line != "Commands:")
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .filter(|line| line.starts_with("  ") && !line.starts_with("   "))
        .map(|line| {
            let mut parts = line.trim().splitn(2, char::is_whitespace);
            let name = parts.next().unwrap_or_default().to_string();
            let description = parts.next().unwrap_or_default().trim().to_string();
            (name, description)
        })
        .collect()
}

#[test]
fn every_command_in_mur_help_has_a_description() {
    let home = TempDir::new().unwrap();
    // A command behind a beta feature is listed only once that feature is on.
    #[cfg(feature = "beta-mur-new")]
    mur(&home, &["beta", "enable", "mur-new"]);
    #[cfg(feature = "beta-mur-topology")]
    mur(&home, &["beta", "enable", "mur-topology"]);

    let help = mur(&home, &["--help"]);
    let commands = listed_commands(&help);
    assert!(!commands.is_empty(), "no Commands section in:\n{help}");

    let bare: Vec<&str> = commands
        .iter()
        .filter(|(_, description)| description.is_empty())
        .map(|(name, _)| name.as_str())
        .collect();
    assert!(
        bare.is_empty(),
        "commands in `mur --help` with no description: {}",
        bare.join(", ")
    );
}
