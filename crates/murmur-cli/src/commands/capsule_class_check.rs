//! `mur __capsule-class-check`: whether each test of a nextest list passes under the limits of the
//! reference capsule, `.config/capsule-class.yaml`, as `mur run` applies them on this host, or
//! narrowed to them inside a capsule. See [`capsule_runtime::capsule_class`].
//!
//! Not a subcommand of `mur`'s command tree: `main` hands it the arguments before the tree is
//! parsed, as it hands a guest worker its own, so it reads no `mur` configuration.

use std::{ffi::OsString, io::Read as _, path::PathBuf, time::Duration};

use capsule_runtime::capsule_class::{
    parse_nextest_list, render_text, run_check, CheckOptions, DEFAULT_REFERENCE,
    DEFAULT_TEST_TIMEOUT,
};
use clap::Parser;

/// The first argument that selects this command.
pub(crate) const COMMAND: &str = "__capsule-class-check";

/// Exit status when every test passes.
const EXIT_PASS: i32 = 0;
/// Exit status when any test does not pass.
const EXIT_CHECK_FAILED: i32 = 1;
/// Exit status for unusable input or a host where no sandbox can be installed.
const EXIT_UNUSABLE: i32 = 2;

/// Run every test of a nextest list under the limits of the capsule test class's reference
/// manifest, and say which cannot pass in a capsule and what access each was denied.
#[derive(Debug, Parser)]
#[command(name = "mur __capsule-class-check")]
struct Args {
    /// `cargo nextest list --message-format json` output, or `-` for stdin.
    #[arg(long, value_name = "FILE")]
    nextest_list: String,
    /// The reference capsule manifest.
    #[arg(long, value_name = "MANIFEST", default_value = DEFAULT_REFERENCE)]
    reference: PathBuf,
    /// The accessible root the tests run with, as a capsule's work folder [default: the current
    /// directory].
    #[arg(long, value_name = "DIR")]
    work_folder: Option<PathBuf>,
    /// Print the report as one JSON object, format `murmur.capsule-class-check/1`.
    #[arg(long)]
    json: bool,
    /// How many test processes run at once [default: the available cores].
    #[arg(long, value_name = "N")]
    jobs: Option<usize>,
    /// Seconds one test runs alone before it is killed and reported timed out.
    #[arg(long, value_name = "SECS", default_value_t = DEFAULT_TEST_TIMEOUT.as_secs())]
    timeout: u64,
}

/// Whether `args` (this process's, program name first) select this command.
pub(crate) fn selected(args: &[OsString]) -> bool {
    args.get(1).is_some_and(|first| first == COMMAND)
}

/// Runs the check with `args` (program name first, then [`COMMAND`]) and returns the exit status.
pub(crate) fn main(args: Vec<OsString>) -> i32 {
    let args = match Args::try_parse_from(args.into_iter().skip(1)) {
        Ok(args) => args,
        Err(error) => {
            let _ = error.print();
            return if error.use_stderr() {
                EXIT_UNUSABLE
            } else {
                EXIT_PASS
            };
        }
    };
    match run(&args) {
        Ok(code) => code,
        Err(message) => {
            capsule_runtime::report_eprintln!("mur __capsule-class-check: {message}");
            EXIT_UNUSABLE
        }
    }
}

fn run(args: &Args) -> Result<i32, String> {
    let list_text = if args.nextest_list == "-" {
        let mut text = String::new();
        std::io::stdin()
            .read_to_string(&mut text)
            .map_err(|error| format!("could not read the nextest list from stdin: {error}"))?;
        text
    } else {
        std::fs::read_to_string(&args.nextest_list)
            .map_err(|error| format!("could not read {}: {error}", args.nextest_list))?
    };
    let list = parse_nextest_list(&list_text)
        .map_err(|error| format!("{}: {error}", args.nextest_list))?;
    let manifest_yaml = std::fs::read_to_string(&args.reference).map_err(|error| {
        format!(
            "could not read the reference manifest {}: {error}",
            args.reference.display()
        )
    })?;
    let work_folder = match &args.work_folder {
        Some(folder) => folder.clone(),
        None => {
            std::env::current_dir().map_err(|error| format!("the current directory: {error}"))?
        }
    };
    let options = CheckOptions {
        reference: args.reference.display().to_string(),
        manifest_yaml,
        work_folder,
        jobs: args.jobs.unwrap_or_else(|| {
            std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get)
        }),
        timeout: Duration::from_secs(args.timeout.max(1)),
    };
    let report = run_check(&list, &options).map_err(|error| {
        let mut message = match error.code {
            Some(code) => format!("{code}: {}", error.reason),
            None => error.reason,
        };
        if let Some(hint) = error.hint {
            message.push_str(&format!("\n  hint: {hint}"));
        }
        message
    })?;
    if args.json {
        let text = serde_json::to_string_pretty(&report)
            .map_err(|error| format!("could not render the report: {error}"))?;
        capsule_runtime::report_println!("{text}");
    } else {
        capsule_runtime::report_print!("{}", render_text(&report));
    }
    Ok(if report.passed() {
        EXIT_PASS
    } else {
        EXIT_CHECK_FAILED
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn os(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn only_the_first_argument_selects_the_check() {
        assert!(selected(&os(&["mur", COMMAND, "--nextest-list", "x"])));
        assert!(!selected(&os(&["mur", "run", COMMAND])));
        assert!(!selected(&os(&["mur"])));
    }

    #[test]
    fn the_flags_default_as_documented() {
        let args = Args::try_parse_from(os(&[COMMAND, "--nextest-list", "l.json"])).unwrap();
        assert_eq!(args.reference, PathBuf::from(".config/capsule-class.yaml"));
        assert_eq!(args.timeout, 120);
        assert!(!args.json);
        assert_eq!(args.jobs, None);
        assert_eq!(args.work_folder, None);
        assert!(
            Args::try_parse_from(os(&[COMMAND])).is_err(),
            "--nextest-list is required"
        );
    }

    #[test]
    fn unusable_input_exits_two() {
        assert_eq!(
            main(os(&[
                "mur",
                COMMAND,
                "--nextest-list",
                "/nonexistent/list.json"
            ])),
            EXIT_UNUSABLE
        );
        assert_eq!(main(os(&["mur", COMMAND, "--bogus"])), EXIT_UNUSABLE);
    }
}
