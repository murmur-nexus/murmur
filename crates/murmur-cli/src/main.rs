// Every write to standard output or standard error goes through `capsule_runtime::diagnostic`,
// whose report path ends the output when a reader goes away instead of panicking.
#![cfg_attr(not(test), deny(clippy::print_stdout, clippy::print_stderr))]

mod allocator;
mod attestation;
mod beta;
// `build.rs` compiles the same file to fix the commit `mur version` reports.
#[cfg(test)]
#[path = "../build/commit.rs"]
mod build_commit;
mod commands;
mod config;
mod default_versions;
mod env_requirements;
mod error;
mod formation_trace;
mod http;
mod live_address;
mod residue;
mod session_address;
mod source;
mod stance;
mod stores;
mod wit_level;

use std::path::PathBuf;

use capsule_runtime::ResumeMode;
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand, ValueEnum};

use commands::deploy::{run_deploy, DeployCommand};
use commands::deploy_ls::run_deploy_ls;
use commands::destroy::run_destroy;
#[cfg(feature = "beta-mur-new")]
use commands::new::run_new;
#[cfg(feature = "beta-mur-topology")]
use commands::topology::{run_topology, TopologyArgs};
use commands::{
    auth::{run_auth, AuthCommand},
    beta::{run_beta, BetaCommand},
    build::run_build,
    build_cache::{run_build_cache, BuildCacheCommand},
    cancel::run_cancel,
    cgroup::{run_cgroup, CgroupCommand},
    config_cmd::{run_config, ConfigCommand},
    control::{run_control, ControlCommand},
    conversation::{
        run_conversation_ls, run_conversation_rm, run_conversation_show, run_conversation_truncate,
        ConversationCommand,
    },
    doctor::run_doctor,
    eval::{
        run_eval_diff, run_eval_diff_run, run_eval_run, run_eval_show, EvalCommand, EvalRunArgs,
    },
    index::run_index,
    install::run_install,
    list::run_list,
    new_roster::run_new_roster,
    pins::{run_pins, run_pins_apply, run_pins_set},
    precompile::run_precompile,
    ps::run_ps,
    publish::run_publish,
    run::run_run,
    run_roster::{run_roster, RosterLaunch},
    search::run_search,
    stop::run_stop,
    token::run_token,
    trace::{
        run_trace_diff, run_trace_list, run_trace_report, run_trace_rm, run_trace_show,
        run_trace_steps, run_trace_sweep, run_trace_verify, TraceCommand,
    },
    trace_attach::{run_trace_attach, AttachRequest},
    trace_export::run_trace_export,
    version::run_version,
    watch::run_watch,
};

/// `mur new --index` as `mur new --roster` reads it.
const ROSTER_INDEX_HELP: &str = "Artifact index whose newest version that fits this mur the \
     members' driver is pinned at: an http:// or https:// URL is fetched; any other value is an \
     index file. \"local\" is refused. Omitted, the index on the latest murmur-artifacts release";

/// `--resume-mode`'s value vocabulary. Separate from [`ResumeMode`] so the runtime enum carries
/// no clap derive and the CLI owns the spelling of its own values.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, ValueEnum)]
#[value(rename_all = "lower")]
enum ResumeModeArg {
    #[default]
    Full,
    Compact,
}

impl From<ResumeModeArg> for ResumeMode {
    fn from(arg: ResumeModeArg) -> Self {
        match arg {
            ResumeModeArg::Full => ResumeMode::Full,
            ResumeModeArg::Compact => ResumeMode::Compact,
        }
    }
}

#[derive(Debug, Parser)]
#[command(author, version, about)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Debug, Subcommand)]
enum PinsCommand {
    /// Pick an exact version of one declared artifact, in murmur.yaml and murmur.lock
    Set {
        /// The artifact and its exact version: <scope>/<name>@<version>
        #[arg(value_name = "SCOPE/NAME@VERSION")]
        artifact: String,
    },
    /// Move every pin that does not fit this mur to a version that does, in murmur.yaml and murmur.lock
    Apply,
}

// Parsed once per process and matched once: `Run`'s flag set making the enum large costs nothing.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Subcommand)]
enum Commands {
    /// List installed artifacts
    List {
        /// Show the global store (~/.murmur/artifacts/) instead of the project store
        #[arg(short = 'g', long)]
        global: bool,
        /// Show artifacts from both the project store and the global store, with a STORE column
        #[arg(long, conflicts_with = "global")]
        all: bool,
        /// Show only artifacts declaring a WIT interface whose name starts with this prefix,
        /// with a CONTRACTS column naming the matches (e.g. `murmur:hook`)
        #[arg(long, value_name = "PREFIX")]
        contract: Option<String>,
        /// Print the listing as one JSON object, adding the artifacts the project's murmur.yaml
        /// declares and whether each is installed
        #[arg(long)]
        json: bool,
    },
    #[cfg(not(feature = "beta-mur-new"))]
    /// Scaffold a formation: ./<NAME>/ holding a roster.yaml and one capsule per member
    New {
        /// Write ./<NAME>/: roster.yaml, lead/murmur.yaml and worker/murmur.yaml. NAME is an
        /// artifact name, and prefixes each member's capsule name
        #[arg(long, value_name = "NAME")]
        roster: String,

        #[arg(long, value_name = "PATH|URL", help = ROSTER_INDEX_HELP)]
        index: Option<String>,
    },
    #[cfg(feature = "beta-mur-new")]
    /// Scaffold a formation with --roster, or generate a murmur.yaml from a plain-language task
    /// description
    New {
        /// Write ./<NAME>/: roster.yaml, lead/murmur.yaml and worker/murmur.yaml. NAME is an
        /// artifact name, and prefixes each member's capsule name
        #[arg(
            long,
            value_name = "NAME",
            conflicts_with_all = ["task"],
            required_unless_present = "task"
        )]
        roster: Option<String>,

        /// Plain-language task description for the capsule to generate (beta: mur-new)
        task: Option<String>,

        /// Artifact index to take the written artifacts' versions from: with --roster, the members'
        /// driver is pinned at its newest version that fits this mur; with a task, so are the
        /// generator's driver, tools and skill, and the generator searches it. An http:// or
        /// https:// URL is fetched; any other value is an index file, which the generator reads
        /// from a copy in its work folder. "local" is refused. Omitted, the index on the latest
        /// murmur-artifacts release
        #[arg(long, value_name = "PATH|URL")]
        index: Option<String>,
    },
    /// Search MAP, the public artifact listing, for artifacts matching a keyword
    Search {
        /// Search query — matched case-insensitively against name, description, and tags
        query: String,

        /// Artifact index to search: "local" lists the global store ~/.murmur/artifacts/; an
        /// http:// or https:// URL is fetched; anything else is a file path. Defaults to
        /// registry.index_url in ~/.murmur/config.yaml, else MAP's index,
        /// https://map.murmur.nexus/facts.json.
        #[arg(long, value_name = "PATH|URL|local")]
        index: Option<String>,

        /// Maximum number of results to show
        #[arg(long, default_value = "10")]
        limit: usize,
    },
    /// Write the artifact index for one release's .mur.zip assets
    Index {
        /// Directory holding the release's .mur.zip assets; other entries are ignored
        dir: PathBuf,

        /// GitHub repository the release belongs to; the index's scope comes from it by the rule
        /// mur install github:<owner>/<repo> uses
        #[arg(long, value_name = "OWNER/REPO")]
        repo: String,

        /// Release tag whose assets the files in DIR are
        #[arg(long, value_name = "TAG")]
        release: String,

        /// Earlier index whose versions not in DIR are kept; may be the output file
        #[arg(long, value_name = "INDEX")]
        merge: Option<PathBuf>,

        /// File to write the index to
        #[arg(short, long, value_name = "FILE", default_value = murmur_artifact::ARTIFACT_INDEX_FILE_NAME)]
        output: PathBuf,
    },
    /// Print this mur's version and commit, the WIT level it serves, that level's package
    /// versions and the machine-readable commands it serves
    Version {
        /// Print one JSON object: mur_version, commit, wit_level, packages and commands
        #[arg(long)]
        json: bool,
    },
    /// Check that every artifact declared in murmur.yaml is present locally
    Doctor {
        /// The address `mur run` would bind the door on, for the public-door check
        /// (default: 127.0.0.1, as for `mur run`).
        #[arg(long, default_value = "127.0.0.1", value_name = "ADDR")]
        bind: String,
        /// Print one JSON document: the verdict, the exit code, the tally and every finding
        #[arg(long)]
        json: bool,
        /// Start each named program, comma-separated, inside the sandbox this project's capsule
        /// would get here and report whether it runs; with no names, a fixed list of common
        /// programs then every capabilities.shell.allow entry
        #[arg(long, value_name = "NAMES", value_delimiter = ',', num_args = 0..=1)]
        programs: Option<Vec<String>>,
    },
    /// Show what the project's murmur.lock pins against murmur.yaml, and whether each pin fits
    Pins {
        /// Print the rows as one JSON object
        #[arg(long)]
        json: bool,
        #[command(subcommand)]
        command: Option<PinsCommand>,
    },
    /// Build a .mur.zip artifact from a source directory
    Build {
        /// Source directory: a folder holding murmur.yaml, or an Agent Skills folder holding
        /// SKILL.md
        #[arg(default_value = ".")]
        source: PathBuf,

        /// Output file path (or directory). Skill builds default to the current directory.
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Publish an existing .mur.zip artifact into the global store (~/.murmur/artifacts/)
    Publish {
        /// Artifact path. If omitted, defaults to <name>-<version>.mur.zip in current directory.
        artifact_path: Option<PathBuf>,
    },
    /// Install artifacts into the project store (.murmur/artifacts/) by default, or globally with -g.
    /// With no arguments, installs all manifest deps from murmur.yaml into the project store.
    Install {
        /// Artifact references, installed in the order given: scope/name@version (the global
        /// store, then the scope's source), scope/name (the newest version that fits, from the
        /// scope's source), github:<owner>/<repo>@<tag>, or a local file path
        /// (./artifact.mur.zip). Omit to install all manifest deps from murmur.yaml.
        #[arg(value_name = "ARTIFACT")]
        artifact: Vec<String>,

        /// Install into the global store (~/.murmur/artifacts/) instead of the project store
        #[arg(short = 'g', long)]
        global: bool,

        /// Skip the work install does ahead of the first launch: compiling WASM artifacts for this
        /// machine and keeping host facts for the manifest's shell.allow binaries; the first launch
        /// does it instead.
        #[arg(long)]
        no_precompile: bool,

        /// Install exactly what murmur.lock pins and never write murmur.lock (for CI). Refuses
        /// with E-REG-005 when there is no murmur.lock, or murmur.yaml declares an artifact the
        /// lock has no entry for or at another version than the lock pins
        #[arg(long, conflicts_with_all = ["artifact", "global"])]
        frozen: bool,

        /// Print one JSON object on stdout naming what was installed and each failure's code,
        /// message and hint; every other line goes to stderr
        #[arg(long)]
        json: bool,
    },
    /// Compile WASM artifacts (.mur.zip files) for this machine, so their first launch loads them instead of compiling
    Precompile {
        /// The .mur.zip files to compile
        #[arg(required = true, value_name = "ZIP")]
        files: Vec<PathBuf>,

        /// The --workdir of the `mur run` that will launch these artifacts. Nothing is stored when
        /// ~/.murmur is inside it, exactly as that launch would store and load nothing
        #[arg(long)]
        workdir: Option<PathBuf>,

        /// Print the report as one JSON object on stdout
        #[arg(long)]
        json: bool,
    },
    /// Import, check and list the Cargo build caches capsules start warm from
    /// (~/.murmur/build-cache/)
    BuildCache {
        #[command(subcommand)]
        command: BuildCacheCommand,
    },
    /// Remove the cgroups killed launches left under the delegated parent
    Cgroup {
        #[command(subcommand)]
        command: CgroupCommand,
    },
    /// Run a capsule component with local lockfile-aware tool resolution
    Run {
        /// Path to murmur.yaml
        #[arg(long, default_value = "./murmur.yaml")]
        manifest: PathBuf,

        /// Run an installed registry artifact by name instead of a project directory.
        /// Requires --capsule-version. The capsule is resolved from the project store, then
        /// the global store, and staged from the artifact bytes in memory: --workdir is the
        /// only directory involved, no murmur.yaml is read from disk, and relative paths the
        /// manifest names are read from inside the package.
        #[arg(
            long,
            value_name = "NAME",
            requires = "capsule_version",
            conflicts_with = "manifest"
        )]
        capsule: Option<String>,

        /// Version of the --capsule artifact to run. Required with --capsule.
        #[arg(long, value_name = "VERSION", requires = "capsule")]
        capsule_version: Option<String>,

        /// The sha256 the --capsule artifact's bytes must hash to. Set by `mur run --roster` on
        /// every member it starts, so a member runs the bytes roster admission validated.
        #[arg(long, value_name = "SHA256", requires = "capsule", hide = true)]
        capsule_sha256: Option<String>,

        /// The project directory the --capsule artifact and its dependencies resolve from, in
        /// place of --workdir. Set by `mur run --roster` on every peer, whose --workdir is a
        /// directory of its own while its stores and lock are the roster's project's.
        #[arg(
            long,
            value_name = "DIR",
            hide = true,
            requires_all = ["capsule", "workdir"]
        )]
        store_root: Option<PathBuf>,

        /// The model to run in place of the manifest's inference.model. Set by `mur run --roster`
        /// on a member whose roster.yaml entry sets `model`.
        #[arg(long, value_name = "MODEL", hide = true, value_parser = parse_roster_model)]
        roster_model: Option<String>,

        /// The effort to run in place of the manifest's inference.effort, read as the manifest
        /// reads it. Set by `mur run --roster` on a member whose roster.yaml entry sets `effort`.
        #[arg(long, value_name = "EFFORT", hide = true, value_parser = parse_roster_effort)]
        roster_effort: Option<String>,

        /// The thinking mode (enabled|disabled) to run in place of the manifest's
        /// inference.thinking. Set by `mur run --roster` on a member whose roster.yaml entry sets
        /// `thinking`.
        #[arg(long, value_name = "MODE", hide = true, value_parser = parse_roster_thinking)]
        roster_thinking: Option<murmur_artifact::ThinkingMode>,

        /// Launch the formation a roster declares. With --task the entry member runs that one
        /// task, then every member stops; without, the entry member takes tasks at its door until
        /// the formation is stopped (mur stop <frm_id>, a signal, or --deadline).
        /// Takes the roster's project directory or its roster.yaml; given with no value it means
        /// ./roster.yaml. Every member runs as its own `mur run` process: the peers first, each
        /// ready once its door answers, then the entry member. --task, --json,
        /// --verbose, --no-env-file and --containment are passed through. --workdir and --context
        /// are passed to the entry member only. --deadline bounds the whole formation: counted
        /// from this launcher's start, every member ends at it.
        #[arg(
            long,
            num_args = 0..=1,
            default_missing_value = "roster.yaml",
            value_name = "PATH",
            conflicts_with_all = [
                "manifest",
                "capsule",
                "capsule_version",
                "capsule_sha256",
                "store_root",
                "roster_model",
                "roster_effort",
                "roster_thinking",
                "spawn_grant_stdin",
                "system_prompt",
                "resume",
                "resume_mode",
                "forget_session",
                "lifecycle_task_acceptance",
                "lifecycle_after_task",
                "bind",
                "port",
                "explain_scope",
                "output",
                "readiness_tokens",
                "workdir_identity",
                "parent_workdir_snapshot",
                "lead_folder",
                "inherited_deadline",
                "parent_pid",
            ]
        )]
        roster: Option<PathBuf>,

        /// With --roster, run the installed roster --roster names as <scope>/<name> at this
        /// version, from the project store, then the global store, in place of a roster folder.
        #[arg(long, value_name = "VERSION", requires = "roster")]
        roster_version: Option<String>,

        /// Read one line from standard input as this launch's spawn approval.
        /// Set by a parent capsule's runtime when it launches a delegated child; the approval is
        /// presented once when the session registers with mur-roost. Standard input is used
        /// rather than an argument or an environment variable, both of which a process running
        /// as the same user can read out of /proc.
        #[arg(long)]
        spawn_grant_stdin: bool,

        /// This launch's task, written as task.md in the session's runtime directory before
        /// launch. The capsule reads it at $MURMUR_RUNTIME_DIR/task.md and cannot change it;
        /// the workdir is left alone. If the value is the path to an existing file its
        /// contents are copied; otherwise the value itself is written as UTF-8 text.
        #[arg(long)]
        task: Option<String>,

        /// Write the task's answer to this file once the task completes: the exact bytes of the
        /// session's out/result.txt, renamed into place in one step. Any other outcome leaves no
        /// file here — a regular file already at the path is removed before the run does anything
        /// else. Requires --task. Refused for a lifecycle that can run another task after it
        /// (queue, sleep).
        #[arg(
            long,
            value_name = "FILE",
            requires = "task",
            conflicts_with_all = ["roster", "explain_scope"]
        )]
        output: Option<PathBuf>,

        /// Replace the manifest's system prompt for this invocation only.
        /// Overrides inference.system_prompt, system_prompt_file and system_prompt_artifact
        /// alike; the value is trimmed, and an empty or whitespace-only value clears the
        /// prompt instead of setting one. murmur.yaml is not modified.
        /// Requires an agent capsule (a manifest with an inference: block).
        #[arg(long, value_name = "TEXT")]
        system_prompt: Option<String>,

        /// End the session this many seconds after `mur run` started, whatever it is doing.
        /// Reached, the runtime cancels the running task and ends the session as a first SIGTERM
        /// does, records deadline_reached, and exits non-zero with E-RUN-053. The agent is told
        /// once, on a tool result, when lifecycle.deadline_notice_secs are left, and, when the
        /// manifest grants capabilities.session_status.read, the session-status tool reports the
        /// time left. Requires an agent capsule (a manifest with an inference: block). At most
        /// 315360000 (ten years). With --roster, the formation's one deadline. A session launched
        /// by a formation or a delegating capsule runs under the earlier of this and the deadline
        /// it inherited.
        #[arg(
            long,
            value_name = "SECONDS",
            value_parser = clap::value_parser!(u64)
                .range(1..=capsule_runtime::session_status::MAX_DEADLINE_SECS)
        )]
        deadline: Option<u64>,

        /// The deadline this session inherits, as milliseconds since the Unix epoch. Set by
        /// `mur run --roster` on every member and by a parent capsule's runtime on every child it
        /// launches; the session runs under the earlier of it and --deadline.
        #[arg(long = "inherited-deadline", value_name = "UNIX_MILLIS", hide = true)]
        inherited_deadline: Option<u64>,

        /// End the session when the process with this pid ends — normally the app that launched
        /// `mur run`, though any process may be named. The process is pinned by its pid and its
        /// start time when `mur run` starts and checked every 500 ms, so a pid the system hands to
        /// another process does not keep the session alive. When it ends, by exiting, crashing or
        /// being killed, the session ends as a first SIGTERM ends it: live tasks are cancelled and
        /// the session exits with status canceled, or ok when it was idle. A script capsule exits
        /// with status 143, as does any session whose process ends while it is still starting up.
        /// A pid no running process holds is refused with E-RUN-073 before anything is staged.
        /// Not with --roster.
        #[arg(long, value_name = "PID", value_parser = clap::value_parser!(u32).range(1..))]
        parent_pid: Option<u32>,

        /// Context id for this run's task, making its conversation record reachable by name.
        /// Two runs given the same id share one record, and a hook granted
        /// capabilities.conversation.read reads what the earlier run left. Must be a single path
        /// segment. Defaults to a fresh id per task. With --roster, the entry member's task runs
        /// under it, so an entry member declaring lifecycle.conversation: threaded continues that
        /// conversation inside the new formation; every other member starts fresh.
        #[arg(long, value_name = "ID")]
        context: Option<String>,

        /// Continue the conversation a previous session ran. Takes the same session address
        /// `mur trace diff` does: a full ses_ id, a 4+-character suffix, an @N ordinal
        /// (@1 = most recent), or a path to a session directory or its trace.jsonl.
        /// Given with no value, it means @1 — the session that just finished.
        /// Resolves that session's context id and runs under it, loading its conversation
        /// record even when the capsule declares lifecycle.conversation: stateless. A capsule
        /// that declares stateless keeps a record to resume only with context.record: on or a
        /// hook granted capabilities.conversation.read.
        /// Cannot be combined with --context, which names the same thing directly.
        #[arg(long, num_args = 0..=1, default_missing_value = "@1", value_name = "SESSION")]
        resume: Option<String>,

        /// How --resume puts the loaded conversation in front of the model
        /// (full|compact, default: full).
        /// full loads the record verbatim; compact runs the capsule's on-compaction hook over
        /// it first and continues from the summary, which is the answer when the conversation
        /// would not fit the context window at all.
        /// full is often the cheaper of the two: a verbatim reload can hit the provider's
        /// prompt cache, while compaction changes the prefix from the first altered token,
        /// guarantees a cache miss, and costs an extra inference call to produce the summary.
        #[arg(long, value_name = "MODE", requires = "resume")]
        resume_mode: Option<ResumeModeArg>,

        /// Drop the harness session --context names, then run this launch's first task as a new
        /// conversation under the same context id.
        /// The answer to E-RUN-036, where the harness no longer holds the conversation a context
        /// names and every later task in it fails the same way.
        /// The run's trace records what was dropped and that a person asked for it.
        /// Requires --context, and applies only to a capsule on inference.transport: process,
        /// which is the only transport whose harness owns the conversation.
        #[arg(long, requires = "context", conflicts_with = "resume")]
        forget_session: bool,

        /// Override manifest lifecycle.task_acceptance (none|single|queue)
        #[arg(long, value_name = "MODE")]
        lifecycle_task_acceptance: Option<String>,

        /// Override manifest lifecycle.after_task (exit|sleep)
        #[arg(long, value_name = "BEHAVIOR")]
        lifecycle_after_task: Option<String>,

        /// Mount a directory as the capsule's accessible workspace.
        /// The agent can read and write all files within this directory.
        /// Session records are kept under ~/.murmur/records/, not inside it.
        /// Defaults to workdir/<session-id>/ beside the manifest.
        /// With --roster, the entry member's folder: it works there and records under its records
        /// group, while it resolves its artifact, lock and .env from the roster's project. Every
        /// other member keeps a directory of its own.
        #[arg(long)]
        workdir: Option<std::path::PathBuf>,

        /// Emit launch info as a single JSON line instead of human-readable output.
        /// Output shape: {"url":"localhost:PORT","pid":N,"session_id":"uuid","name":"...","version":"...","workdir":"/path"},
        /// plus "auth":"bearer" for a door declaring network.authentication.
        /// When both --json and --verbose are set, --json takes precedence and no human output is produced.
        #[arg(long)]
        json: bool,

        /// Put every door token the session minted on the --json readiness line, under "tokens".
        /// Set by a parent capsule's runtime when it launches a delegated child, and by
        /// `mur run --roster` on every peer: both read the readiness line on a pipe nothing else
        /// holds. Anything a person reads gets `mur token` instead.
        #[arg(long, hide = true, requires = "json")]
        readiness_tokens: bool,

        /// The <dev>:<ino> the --workdir directory must have. Set by a parent capsule's runtime
        /// for the directory it created for a delegated child; a launch whose --workdir is any
        /// other directory is refused with E-RUN-051 before anything is written there.
        #[arg(long, hide = true, requires = "workdir", value_name = "DEV:INO")]
        workdir_identity: Option<String>,

        /// What a parent capsule's runtime copied from its own work folder into the --workdir
        /// directory before launching this delegated child, as JSON. Recorded as
        /// session_start.effective_grants.parent_workdir and in MURMUR.md; it grants nothing.
        #[arg(
            long,
            hide = true,
            requires = "workdir",
            value_name = "JSON",
            value_parser = parse_parent_workdir_snapshot
        )]
        parent_workdir_snapshot: Option<capsule_runtime::WorkdirSnapshot>,

        /// The formation lead's work folder, lent read-only. Set by `mur run --roster` on a member
        /// whose roster entry says `reads_lead: true`; refused with E-ROS-010 when the launch
        /// cannot keep it read-only.
        #[arg(long, hide = true, requires = "workdir", value_name = "DIR")]
        lead_folder: Option<PathBuf>,

        /// Print extended startup info: workdir, manifest identity, driver, and installed skills.
        /// Session ID is always shown at startup regardless of this flag.
        /// When both --json and --verbose are set, --json takes precedence and no human output is produced.
        #[arg(long, short = 'v')]
        verbose: bool,

        /// Address for the HTTP server to bind on (default: 127.0.0.1).
        /// Use 0.0.0.0 to make the capsule reachable from outside the machine.
        #[arg(long, default_value = "127.0.0.1", value_name = "ADDR")]
        bind: String,

        /// Bind the door on exactly this port (1-65535), overriding network.internal_port. A port
        /// already bound fails the launch with E-RUN-010. Without it, the port is
        /// network.internal_port, or one the OS assigns when the manifest declares none.
        #[arg(long, value_name = "PORT", value_parser = clap::value_parser!(u16).range(1..))]
        port: Option<u16>,

        /// Read the door key from this file, and create it there (mode 0600, 32 random bytes) when
        /// nothing is at the path, so every launch with it mints the same door tokens. An existing
        /// file must be a regular 32-byte file owned by this user with no group or other access;
        /// anything else fails the launch with E-IO-003. Its directory is not created. Ignored for
        /// a capsule that declares no network.authentication.
        #[arg(long, value_name = "PATH")]
        door_key_file: Option<PathBuf>,

        /// Skip auto-loading the workspace-root .env file for this invocation.
        /// Recommended default for CI/CD pipelines: inject secrets as scoped
        /// environment variables from a vault or secrets manager instead.
        #[arg(long)]
        no_env_file: bool,

        /// Require at least this containment class (advisory|scoped|sealed).
        /// Combined with capabilities.containment in murmur.yaml and containment in
        /// .murmur/config.yaml by taking the strongest — this flag can raise the floor
        /// but never lower one another source already set. `mur run` refuses to launch
        /// when the host's kernel cannot provide the resulting class. Overrides
        /// `containment: unconfined` in ~/.murmur/config.yaml for this run.
        #[arg(long, value_name = "CLASS")]
        containment: Option<String>,

        /// Run the capsule on the host as you: its shell commands, plan shell steps and process
        /// harness get your HOME, your whole environment, the host filesystem and network, and no
        /// no_new_privs, so sudo works where your sudoers allows it. Refused when mur runs as root,
        /// and when the manifest or a config file declares a containment floor. Never spreads: a
        /// delegated child or plan capsule step runs contained. With --roster, every member is
        /// passed --unconfined.
        #[arg(long, conflicts_with = "containment")]
        unconfined: bool,

        /// Set by every launch the runtime makes on the operator's behalf (a delegated child, a
        /// plan capsule step, a contained roster member, a deployed capsule): this launch runs
        /// contained, whatever the global config says, and refuses --unconfined.
        #[arg(long, hide = true)]
        contained_launch: bool,

        /// Print the effective grant set and the declared/achieved containment classes,
        /// then exit 0 without staging or launching anything. Read-only: it reports even
        /// when the declared floor is not met, and never creates a workdir.
        #[arg(long)]
        explain_scope: bool,
    },
    /// Inspect and prune the durable conversation records under ~/.murmur/conversations/
    Conversation {
        #[command(subcommand)]
        command: ConversationCommand,
    },
    /// Analyze trace.jsonl files from past sessions
    Trace {
        #[command(subcommand)]
        command: TraceCommand,
    },
    /// Run structured evaluations against capsule sessions
    Eval {
        #[command(subcommand)]
        command: EvalCommand,
    },
    #[cfg(feature = "beta-mur-topology")]
    /// Render running capsule sessions as a topology graph from OTel trace data
    Topology(TopologyArgs),
    /// Watch a running capsule's output stream
    Watch {
        /// Running session to watch: @1, a ses_ id, or a 4-character suffix of one
        #[arg(value_name = "SESSION")]
        session: Option<String>,
        /// Capsule address to reach directly, e.g. localhost:12345
        #[arg(long, value_name = "HOST:PORT", conflicts_with = "session")]
        url: Option<String>,
    },
    /// Stop one running task on a capsule, leaving the session running
    Cancel {
        /// Running session holding the task: @1, a ses_ id, or a 4-character suffix of one.
        /// With --url, give the task id alone.
        #[arg(value_name = "SESSION")]
        session: Option<String>,
        /// Task to stop (e.g. tsk_0199...)
        #[arg(value_name = "TASK_ID")]
        task_id: Option<String>,
        /// Capsule address to reach directly, e.g. localhost:12345
        #[arg(long, value_name = "HOST:PORT")]
        url: Option<String>,
    },
    /// Change what a running capsule's control: block lets a controller change
    Control {
        #[command(subcommand)]
        command: ControlCommand,
    },
    /// List the capsules running on this machine
    ///
    /// Listing also removes the record of every capsule whose process is gone, and of every
    /// record file that cannot be read: the record directory is a hint, and the listing is what
    /// keeps it true. One stderr line counts what was removed; --verbose names each. --json
    /// lists the same capsules and removes nothing.
    Ps {
        /// Name every record removed because its capsule is gone, and summarise formations known
        /// only from removed records
        #[arg(long)]
        verbose: bool,
        /// Print one JSON object, the stable interface documented under mur ps --json. Removes
        /// nothing
        #[arg(long, conflicts_with = "verbose")]
        json: bool,
    },
    /// Print a door token of a running capsule
    Token {
        /// Running session: @1, a ses_ id, or a 4-character suffix of one (default: @1)
        #[arg(value_name = "SESSION")]
        session: Option<String>,
        /// The credential whose token to print: operator, or a name the capsule's
        /// network.authentication.credentials declares
        #[arg(long, value_name = "NAME", default_value = murmur_artifact::OPERATOR_CREDENTIAL)]
        credential: String,
    },
    /// Stop one running capsule, or a whole formation, ending everything it still holds
    Stop {
        /// Running session to stop: @1, a ses_ id, or a 4-character suffix of one; or a formation id (frm_…) to stop every member
        #[arg(value_name = "SESSION")]
        session: String,
        /// Seconds to wait after SIGTERM before SIGKILL; 0 escalates immediately
        #[arg(long, default_value = "10", value_name = "SECONDS")]
        timeout: u64,
    },
    /// Deploy capsules over SSH to Linux VMs you already run (mur creates and deletes no VMs), and
    /// list what is deployed
    Deploy {
        #[command(subcommand)]
        command: DeployCommand,
    },
    /// Take a deployment down on its host and remove it from the deployment list
    ///
    /// For a manual deployment (`mur deploy run --host`) it logs in to the host, stops the
    /// capsule's service, copies the deployment's session records to
    /// ~/.murmur/records/deployments/<id>/ on this machine, removes its port forwarding, ufw rule,
    /// files, .env and session records, and, when it is the last deployment on the host, what
    /// deploy installed there (/usr/local/bin/mur, /root/.murmur, route_localnet), then removes
    /// the record. A provider deployment's VM is not
    /// terminated by this build: destroy refuses it (E-DEPLOY-013) and keeps its record. Anything
    /// it could not change is E-DEPLOY-013, and the record is kept so a retry can finish the job
    Destroy {
        /// Deployment ID returned by `mur deploy run`; a unique prefix is enough
        deployment_id: String,
        /// SSH login user on the host (default: the user the deploy logged in as)
        #[arg(long)]
        ssh_user: Option<String>,
        /// Path to the SSH private key (default: the key the deploy used, else the SSH agent /
        /// default keys)
        #[arg(long)]
        ssh_key: Option<std::path::PathBuf>,
        /// Remove the record and local files even when the host could not be cleaned, or the VM
        /// not terminated
        #[arg(long)]
        forget: bool,
        /// Remove the deployment's session records from the host without copying them to this
        /// machine
        #[arg(long)]
        discard_records: bool,
        /// Trust the SSH host key the host now presents, when its fingerprint is this one, in
        /// place of the one pinned for it (E-DEPLOY-016). Check it on the host itself first
        #[arg(
            long,
            value_name = "SHA256:FINGERPRINT",
            value_parser = commands::host_key::parse_fingerprint
        )]
        accept_host_key: Option<String>,
    },
    /// Manage opt-in beta features
    Beta {
        #[command(subcommand)]
        command: BetaCommand,
    },
    /// Set and read mur configuration keys, such as spend.machine_tokens_per_day (global
    /// ~/.murmur/config.yaml and project-level <cwd>/.murmur/config.yaml)
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Write an OAuth credential's oauth.NAME entry into ~/.murmur/config.yaml, sign in to it,
    /// show whether it is signed in, and sign out. The state lives in ~/.murmur/oauth/NAME.json
    Auth {
        #[command(subcommand)]
        command: AuthCommand,
    },
}

fn parse_roster_model(value: &str) -> Result<String, String> {
    if value.trim().is_empty() {
        return Err("must not be blank".to_string());
    }
    Ok(value.to_string())
}

fn parse_roster_effort(value: &str) -> Result<String, String> {
    match murmur_artifact::effort_value_problem(value) {
        None => Ok(value.to_string()),
        Some(problem) => Err(problem),
    }
}

fn parse_roster_thinking(value: &str) -> Result<murmur_artifact::ThinkingMode, String> {
    murmur_artifact::ThinkingMode::from_wire(value)
        .ok_or_else(|| format!("'{value}' is not a thinking mode; write enabled or disabled"))
}

/// `mur run --parent-workdir-snapshot`'s value: the snapshot JSON a delegating parent's runtime
/// built. Anything else is a usage error naming the flag.
fn parse_parent_workdir_snapshot(value: &str) -> Result<capsule_runtime::WorkdirSnapshot, String> {
    serde_json::from_str(value).map_err(|error| {
        format!("not a work-folder snapshot as a parent's runtime writes it: {error}")
    })
}

/// The capsule and the task `mur cancel` was given.
///
/// The positional list is `<SESSION> <TASK_ID>`, and `--url` stands in for the session address,
/// leaving `<TASK_ID>` alone. Any other shape is a usage error, reported by clap in the same words
/// as every other usage error.
fn cancel_arguments(
    session: Option<String>,
    task_id: Option<String>,
    url: Option<String>,
) -> Result<(live_address::Target, String), error::CliError> {
    match (url, session, task_id) {
        (Some(url), Some(task_id), None) => Ok((live_address::Target::Url(url), task_id)),
        (Some(_), _, _) => cancel_usage_error(
            "--url names the capsule, so the task id is the only positional: \
             mur cancel --url <HOST:PORT> <TASK_ID>",
        ),
        (None, Some(session), Some(task_id)) => {
            Ok((live_address::target(Some(&session), None)?, task_id))
        }
        (None, _, _) => cancel_usage_error(
            "mur cancel names a running session and the task to stop: mur cancel <SESSION> <TASK_ID>",
        ),
    }
}

/// Renders `message` off the `cancel` subcommand so the usage line under it is `mur cancel`'s own.
fn cancel_usage_error(message: &str) -> ! {
    subcommand_usage_error(
        &["cancel"],
        clap::error::ErrorKind::MissingRequiredArgument,
        message,
    )
}

/// Renders `message` as a usage error of the subcommand at `path` (e.g. `["beta", "enable"]`), so
/// the usage line under it is that subcommand's own, and exits 2. A freshly built
/// [`Cli::command`] has no `bin_name`, and would print the crate name instead.
fn subcommand_usage_error(path: &[&str], kind: clap::error::ErrorKind, message: &str) -> ! {
    let mut command = Cli::command().bin_name("mur");
    command.build();
    for name in path {
        command = command
            .find_subcommand_mut(name)
            .unwrap_or_else(|| panic!("{name} is a subcommand"))
            .clone();
    }
    command.error(kind, message).exit()
}

/// Refuses a command owned by a beta feature this build lacks or the user has not enabled:
/// prints the refusal to stderr and exits 1.
fn exit_on_beta_refusal(
    subject: &str,
    feature: &beta::BetaFeature,
    refusal: beta::BetaRefusal,
    aside: Option<&str>,
) -> ! {
    capsule_runtime::report_eprintln!("{}", beta::render_refusal(subject, feature, refusal, aside));
    std::process::exit(1)
}

/// Appended to the refusal of `mur new <task>`: the form of `mur new` every build has.
const NEW_ROSTER_ASIDE: &str = "`mur new --roster <NAME>` scaffolds a formation without it";

// `mur` catches a panic raised while it serves a guest's host call and fails only that call's
// task; under `panic = "abort"` the same panic ends every task and the session with it.
#[cfg(panic = "abort")]
compile_error!(
    "mur must be built with panic = \"unwind\": a panic serving a guest's host call fails that \
     call's task, and capsule_runtime::panic_scope aborts on every other panic"
);

const DOCS_HELP_TEMPLATE: &str = "{before-help}{about-with-newline}Docs for people and agents: https://docs.murmur.nexus/llms.txt\n\n{usage-heading} {usage}\n\n{all-args}{after-help}";

/// Sets the help template that shows the docs line on a command and on all its subcommands.
fn with_docs_help(mut cmd: clap::Command) -> clap::Command {
    // Build first so clap's generated `help` subcommands exist and get the template too.
    cmd.build();
    apply_docs_help(cmd)
}

fn apply_docs_help(cmd: clap::Command) -> clap::Command {
    let names: Vec<String> = cmd
        .get_subcommands()
        .map(|sc| sc.get_name().to_string())
        .collect();
    let mut cmd = cmd.help_template(DOCS_HELP_TEMPLATE);
    for name in names {
        cmd = cmd.mut_subcommand(name, apply_docs_help);
    }
    cmd
}

fn main() {
    // First, before any thread starts: a panic outside a host-call scope ends the process by
    // `SIGABRT`, a guest worker's included.
    capsule_runtime::panic_scope::install_process_policy();
    if let Err(e) = capsule_runtime::security::harden_process_dumpable() {
        capsule_runtime::report_eprintln!(
            "mur: warning: failed to harden process against /proc environ reads: {e}"
        );
    }
    capsule_runtime::crypto_provider::install_process_default();

    // A guest worker is this binary re-executed by `mur run`: intercepted before any
    // configuration is read, so the worker reads nothing of its own.
    if let Some(entry) = capsule_runtime::guest_worker::entry_kind(std::env::args_os()) {
        std::process::exit(capsule_runtime::guest_worker::worker_main(entry));
    }
    // The capsule test class's check is a contributor tool, kept out of the command tree and
    // reading no configuration.
    let args: Vec<std::ffi::OsString> = std::env::args_os().collect();
    if commands::capsule_class_check::selected(&args) {
        std::process::exit(commands::capsule_class_check::main(args));
    }
    // Every guest a command runs runs in a guest worker; a store created in this process is
    // refused from here on.
    capsule_runtime::guest_worker::use_worker_processes();
    // Before any command reads or reports anything: every value under the global config's
    // `credentials:` is masked in whatever this process prints, a config parse error included.
    if let Ok(path) = config::mur_config_path() {
        capsule_runtime::secret_mask::register_config_credentials(&path);
    }

    // Read on first use: by the gate below only for a beta command this build includes, by
    // `mur new <task>`'s dispatch, and by the hiding of disabled beta commands, which runs only
    // on an invocation that can print the top-level command list or `mur new`'s help. Any other
    // command, `mur run` included, does not read it here.
    let beta_config =
        std::cell::LazyCell::new(|| config::load_effective_mur_config().unwrap_or_default().beta);

    // A command a beta feature owns whole gets the same answer for its `--help`, for `mur help
    // <command>` and for the command itself, before clap parses any of them.
    if let Some((command, feature)) = beta::gated_command(&args) {
        let refusal = if !feature.built {
            Some(beta::BetaRefusal::NotBuilt)
        } else if !beta_config.is_enabled(feature.name) {
            Some(beta::BetaRefusal::NotEnabled)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            exit_on_beta_refusal(&format!("`mur {command}`"), feature, refusal, None);
        }
    }

    #[cfg(any(feature = "beta-mur-new", feature = "beta-mur-topology"))]
    let mut cmd = Cli::command();
    #[cfg(not(any(feature = "beta-mur-new", feature = "beta-mur-topology")))]
    let cmd = Cli::command();

    // Hiding a disabled beta command changes only the top-level command list and `mur new`'s
    // help, and it reads the config, so no other invocation applies it.
    #[cfg(any(feature = "beta-mur-new", feature = "beta-mur-topology"))]
    if beta::can_print_command_list(&cmd, &args) {
        // `mur new --roster` is in every build; only the task form is beta.
        #[cfg(feature = "beta-mur-new")]
        if !beta_config.is_enabled("mur-new") {
            cmd = cmd.mut_subcommand("new", |sc| {
                sc.about(
                    "Scaffold a formation: ./<NAME>/ holding a roster.yaml and one capsule per member",
                )
                .mut_arg("task", |arg| arg.hide(true))
                .mut_arg("index", |arg| arg.help(ROSTER_INDEX_HELP))
            });
        }
        #[cfg(feature = "beta-mur-topology")]
        if !beta_config.is_enabled("mur-topology") {
            cmd = cmd.mut_subcommand("topology", |sc| sc.hide(true));
        }
    }

    let matches = with_docs_help(cmd)
        .try_get_matches()
        .unwrap_or_else(|e| exit_on_parse_error(&e));
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit());
    // Before any command can resolve a cgroup scope, which reads the setting once per process.
    capsule_runtime::configure_user_scope(config::global_cgroup_user_scope());

    let result = match cli.command {
        #[cfg(not(feature = "beta-mur-new"))]
        Commands::New { roster, index } => run_new_roster(&roster, index.as_deref()),
        #[cfg(feature = "beta-mur-new")]
        Commands::New {
            roster: Some(roster),
            index,
            ..
        } => run_new_roster(&roster, index.as_deref()),
        #[cfg(feature = "beta-mur-new")]
        Commands::New {
            roster: None,
            task,
            index,
        } => {
            if !beta_config.is_enabled("mur-new") {
                exit_on_beta_refusal(
                    "`mur new <task>`",
                    beta::find_beta_feature("mur-new").expect("mur-new is a known beta feature"),
                    beta::BetaRefusal::NotEnabled,
                    Some(NEW_ROSTER_ASIDE),
                );
            }
            // clap requires --roster or <task>, so a task is present here.
            run_new(&task.unwrap_or_default(), index.as_deref())
        }
        Commands::List {
            global,
            all,
            contract,
            json,
        } => run_list(global, all, contract.as_deref(), json),
        Commands::Search {
            query,
            index,
            limit,
        } => run_search(&query, index.as_deref(), limit),
        Commands::Index {
            dir,
            repo,
            release,
            merge,
            output,
        } => run_index(&dir, &repo, &release, merge.as_deref(), &output),
        Commands::Version { json } => {
            run_version(json);
            Ok(())
        }
        Commands::Doctor {
            bind,
            json,
            programs,
        } => run_doctor(&bind, json, programs.as_deref()),
        Commands::Pins { json, command } => match command {
            Some(PinsCommand::Set { artifact }) => match run_pins_set(&artifact) {
                0 => Ok(()),
                code => std::process::exit(code),
            },
            Some(PinsCommand::Apply) => match run_pins_apply() {
                0 => Ok(()),
                code => std::process::exit(code),
            },
            None => match run_pins(json) {
                0 => Ok(()),
                code => std::process::exit(code),
            },
        },
        Commands::Build { source, output } => run_build(&source, output.as_deref()),
        Commands::Publish { artifact_path } => run_publish(artifact_path.as_deref()),
        Commands::Install {
            artifact,
            global,
            no_precompile,
            frozen,
            json,
        } => run_install(&artifact, global, no_precompile, frozen, json),
        Commands::Precompile {
            files,
            workdir,
            json,
        } => run_precompile(&files, workdir.as_deref(), json),
        Commands::BuildCache { command } => run_build_cache(command),
        Commands::Cgroup { command } => run_cgroup(command),
        Commands::Run {
            roster: Some(roster),
            roster_version,
            task,
            json,
            verbose,
            no_env_file,
            containment,
            unconfined,
            contained_launch,
            deadline,
            workdir,
            context,
            ..
        } => match run_roster(RosterLaunch {
            roster: &roster,
            roster_version: roster_version.as_deref(),
            workdir: workdir.as_deref(),
            context: context.as_deref(),
            task: task.as_deref(),
            json,
            verbose,
            no_env_file,
            containment: containment.as_deref(),
            unconfined,
            contained_launch,
            deadline,
        }) {
            // Every member has been stopped and reaped by the time a status comes back, so this
            // exit leaves nothing running.
            Ok(0) => Ok(()),
            Ok(code) => std::process::exit(code),
            Err(error) => Err(error),
        },
        Commands::Run {
            manifest,
            capsule,
            capsule_version,
            capsule_sha256,
            store_root,
            roster_model,
            roster_effort,
            roster_thinking,
            roster: None,
            spawn_grant_stdin,
            task,
            output,
            system_prompt,
            deadline,
            inherited_deadline,
            parent_pid,
            context,
            resume,
            resume_mode,
            forget_session,
            lifecycle_task_acceptance,
            lifecycle_after_task,
            workdir,
            json,
            readiness_tokens,
            workdir_identity,
            parent_workdir_snapshot,
            lead_folder,
            verbose,
            bind,
            port,
            door_key_file,
            no_env_file,
            containment,
            unconfined,
            contained_launch,
            explain_scope,
            // Refused by clap without --roster, which the arm above takes.
            roster_version: _,
        } => run_run(
            &manifest,
            capsule.as_deref(),
            capsule_version.as_deref(),
            capsule_sha256.as_deref(),
            store_root.as_deref(),
            spawn_grant_stdin,
            task.as_deref(),
            output.as_deref(),
            system_prompt.as_deref(),
            deadline,
            inherited_deadline,
            parent_pid,
            context.as_deref(),
            resume.as_deref(),
            resume_mode.unwrap_or_default().into(),
            forget_session,
            lifecycle_task_acceptance.as_deref(),
            lifecycle_after_task.as_deref(),
            workdir,
            json,
            readiness_tokens,
            workdir_identity.as_deref(),
            parent_workdir_snapshot,
            lead_folder.as_deref(),
            verbose,
            &bind,
            port,
            door_key_file.as_deref(),
            no_env_file,
            containment.as_deref(),
            stance::StanceFlags {
                unconfined,
                contained_launch,
            },
            explain_scope,
            murmur_artifact::RosterInference {
                model: roster_model,
                effort: roster_effort,
                thinking: roster_thinking,
            },
        ),
        Commands::Conversation { command } => match command {
            ConversationCommand::Ls {
                record,
                message,
                json,
            } => run_conversation_ls(record, message, json),
            ConversationCommand::Show {
                context_id,
                record,
                json,
            } => run_conversation_show(&context_id, record, json),
            ConversationCommand::Rm {
                context_id,
                all,
                yes,
                record,
                manifest,
            } => run_conversation_rm(context_id, all, yes, record, manifest),
            ConversationCommand::Truncate {
                context_id,
                keep,
                record,
                manifest,
            } => run_conversation_truncate(&context_id, keep, record, manifest),
        },
        Commands::Trace { command } => match command {
            TraceCommand::Show {
                session,
                workdir,
                body,
                turn,
            } => run_trace_show(session, workdir, body, turn),
            TraceCommand::Steps {
                session,
                verbose,
                workdir,
            } => run_trace_steps(session, workdir, verbose),
            TraceCommand::Diff {
                before,
                after,
                workdir,
            } => run_trace_diff(before, after, workdir),
            TraceCommand::Report {
                sessions,
                last,
                since,
                workdir,
            } => run_trace_report(sessions, last, since, workdir),
            TraceCommand::List { workdir, json } => run_trace_list(workdir, json),
            TraceCommand::Verify {
                session,
                workdir,
                bundle,
                public_key,
                json,
            } => run_trace_verify(session, workdir, bundle, public_key, json),
            TraceCommand::Export {
                session,
                out,
                workdir,
                json,
            } => run_trace_export(session, out, workdir, json),
            TraceCommand::Attach {
                session,
                evaluator,
                value,
                value_file,
                event,
                workdir,
                public_key,
                json,
            } => run_trace_attach(AttachRequest {
                session,
                evaluator,
                value,
                value_file,
                events: event,
                workdir,
                public_key,
                json,
            }),
            TraceCommand::Rm {
                session,
                workdir,
                json,
            } => run_trace_rm(session, workdir, json),
            TraceCommand::Sweep => run_trace_sweep(),
        },
        Commands::Eval { command } => match command {
            EvalCommand::Show {
                session,
                workdir,
                json,
            } => run_eval_show(session, workdir, json),
            EvalCommand::Diff {
                a,
                b,
                workdir,
                run,
                json,
                require,
            } => match run {
                Some(run) => run_eval_diff_run(&run, workdir, json, &require),
                None => run_eval_diff(a, b, workdir),
            },
            EvalCommand::Run {
                capsule,
                dataset,
                variant,
                repeat,
            } => run_eval_run(EvalRunArgs {
                capsule: capsule.as_deref(),
                dataset: dataset.as_deref(),
                variant: variant.as_deref(),
                repeat,
            }),
        },
        #[cfg(feature = "beta-mur-topology")]
        Commands::Topology(args) => run_topology(&args),
        Commands::Watch { session, url } => {
            live_address::target(session.as_deref(), url.as_deref())
                .and_then(|target| run_watch(&target))
        }
        Commands::Cancel {
            session,
            task_id,
            url,
        } => cancel_arguments(session, task_id, url)
            .and_then(|(target, task_id)| run_cancel(&target, &task_id)),
        Commands::Control { command } => run_control(command),
        Commands::Ps { verbose, json } => run_ps(verbose, json),
        Commands::Token {
            session,
            credential,
        } => run_token(session.as_deref(), &credential),
        Commands::Stop { session, timeout } => run_stop(&session, timeout),
        Commands::Deploy { command } => match command {
            DeployCommand::Run {
                host,
                ssh_user,
                ssh_key,
                manifest,
                workdir,
                mur_binary,
                roost_binary,
                env_vars,
                env_file,
                deploy_platform,
                no_precompile,
                port,
                json,
                replace,
                allow_exit,
                reach_check,
                accept_host_key,
            } => run_deploy(
                &host,
                ssh_key.as_deref(),
                &ssh_user,
                &manifest,
                workdir.as_deref(),
                mur_binary.as_deref(),
                roost_binary.as_deref(),
                &env_vars,
                env_file.as_deref(),
                &deploy_platform,
                no_precompile,
                port,
                json,
                replace,
                allow_exit,
                reach_check.as_deref(),
                accept_host_key.as_deref(),
            ),
            DeployCommand::Ls { no_check } => run_deploy_ls(no_check),
        },
        Commands::Destroy {
            deployment_id,
            ssh_user,
            ssh_key,
            forget,
            discard_records,
            accept_host_key,
        } => run_destroy(
            &deployment_id,
            ssh_user.as_deref(),
            ssh_key.as_deref(),
            forget,
            discard_records,
            accept_host_key.as_deref(),
        ),
        Commands::Beta { command } => run_beta(&command),
        Commands::Config { command } => run_config(&command),
        Commands::Auth { command } => run_auth(&command),
    };

    match result {
        Err(err) => exit_with_error(&err),
        Ok(()) => {
            if let Some(failure) = capsule_runtime::diagnostic::stdout_failure() {
                exit_on_stdout_failure(&failure);
            }
        }
    }
}

/// Exit as `clap::Error::exit` does, except that help or version text standard output refuses
/// for a reason other than a gone reader, such as `ENOSPC` on a redirect to a full disk, fails
/// with `E-IO-003` and exit 1 instead of exit 0.
///
/// Only `DisplayHelp` and `DisplayVersion` go to stdout; every other kind, including
/// `DisplayHelpOnMissingArgumentOrSubcommand`, is a usage error clap writes to stderr with exit 2.
/// `Error::print` writes the text itself so the stream and the colour choice (the command's
/// `ColorChoice`, then `anstream`'s terminal and `NO_COLOR`/`CLICOLOR` checks on stdout) stay
/// clap's own.
///
/// A `--registry` flag refused as an unknown argument is followed by one `hint:` line naming
/// where the invoked command reads or writes artifacts instead.
fn exit_on_parse_error(err: &clap::Error) -> ! {
    if is_new_task_without_beta_mur_new(err) {
        exit_on_beta_refusal(
            "`mur new <task>`",
            beta::find_beta_feature("mur-new").expect("mur-new is a known beta feature"),
            beta::BetaRefusal::NotBuilt,
            Some(NEW_ROSTER_ASIDE),
        );
    }
    if err.use_stderr() {
        let hint = is_registry_flag(err)
            .then(|| std::env::args_os().nth(1))
            .flatten()
            .and_then(|subcommand| registry_flag_hint(subcommand.to_str()?));
        let Some(hint) = hint else { err.exit() };
        let _ = err.print();
        capsule_runtime::report_eprintln!("  hint: {hint}");
        std::process::exit(err.exit_code());
    }
    let written = err
        .print()
        .and_then(|()| std::io::Write::flush(&mut std::io::stdout()));
    match written {
        Err(failure) if failure.kind() != std::io::ErrorKind::BrokenPipe => {
            exit_on_stdout_failure(&failure)
        }
        _ => std::process::exit(err.exit_code()),
    }
}

/// Whether `err` refuses a positional argument to `mur new` in a build without `beta-mur-new`,
/// where `new` has no task positional: that argument is a task for the form this build lacks.
fn is_new_task_without_beta_mur_new(err: &clap::Error) -> bool {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    !cfg!(feature = "beta-mur-new")
        && err.kind() == ErrorKind::UnknownArgument
        && std::env::args_os()
            .nth(1)
            .is_some_and(|first| first == "new")
        && matches!(
            err.get(ContextKind::InvalidArg),
            Some(ContextValue::String(arg)) if !arg.starts_with('-')
        )
}

/// Whether `err` refuses an unknown `--registry` or `--registry=<value>` argument.
fn is_registry_flag(err: &clap::Error) -> bool {
    use clap::error::{ContextKind, ContextValue, ErrorKind};
    err.kind() == ErrorKind::UnknownArgument
        && matches!(
            err.get(ContextKind::InvalidArg),
            Some(ContextValue::String(arg)) if arg == "--registry" || arg.starts_with("--registry=")
        )
}

/// The hint for a `--registry` flag passed to `subcommand`: where that command reads or writes
/// artifacts, or `None` for a command with nothing to name. `mur` has no global flags, so the
/// subcommand is the first argument.
fn registry_flag_hint(subcommand: &str) -> Option<&'static str> {
    match subcommand {
        "install" => Some(
            "`mur install` resolves from the global store ~/.murmur/artifacts/, then the \
             registry.sources in ~/.murmur/config.yaml",
        ),
        "publish" => Some("`mur publish` writes into the global store ~/.murmur/artifacts/"),
        "search" => Some("to choose the artifact index, pass --index <PATH|URL|local>"),
        "new" => Some("to choose the artifact index, pass --index <PATH|URL>"),
        _ => None,
    }
}

/// Fail a command whose standard output refused a write with `E-IO-003` and exit 1.
fn exit_on_stdout_failure(failure: &impl std::fmt::Display) -> ! {
    exit_with_error(&error::CliError::new(
        error::E_IO_003,
        format!("failed to write to standard output: {failure}"),
    ))
}

/// Report a failed command and exit 1.
///
/// Reached after a session has announced itself, when standard error may be closed: a bare
/// `eprintln!` would panic and replace exit status 1 with an abort.
fn exit_with_error(err: &impl std::fmt::Display) -> ! {
    capsule_runtime::runtime_err!("{err}");
    std::process::exit(1);
}

#[cfg(test)]
mod docs_help_tests {
    use clap::CommandFactory;

    const LINE: &str = "Docs for people and agents: https://docs.murmur.nexus/llms.txt";

    fn walk(cmd: &mut clap::Command, path: &str, seen: &mut usize) {
        for long in [false, true] {
            let help = if long {
                cmd.render_long_help().to_string()
            } else {
                cmd.render_help().to_string()
            };
            assert_eq!(help.matches(LINE).count(), 1, "{path} (long={long})");
            let at = help.find(LINE).unwrap();
            assert!(
                at < help.find("Usage:").unwrap(),
                "{path}: line before Usage"
            );
        }
        *seen += 1;
        let names: Vec<String> = cmd
            .get_subcommands()
            .map(|sc| sc.get_name().to_string())
            .collect();
        for name in names {
            let sub = cmd.find_subcommand_mut(&name).unwrap();
            walk(sub, &format!("{path} {name}"), seen);
        }
    }

    #[test]
    fn every_command_help_shows_the_docs_line() {
        let mut cmd = super::with_docs_help(super::Cli::command());
        let mut seen = 0;
        walk(&mut cmd, "mur", &mut seen);
        assert!(seen > 10, "walked {seen} commands");
    }
}
