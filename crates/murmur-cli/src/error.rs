use std::{fmt, path::Path};

use capsule_runtime::{
    process_driver::PROCESS_DRIVER_IFACE, RosterRefusal, RuntimeError, MAX_ARTIFACT_CONFIG_BYTES,
};
use murmur_artifact::{
    BuildError, ManifestError, RegistryError, MANIFEST_FILENAME, REGISTRY_BLOCK_HINT,
    RETIRED_AUTH_BLOCK,
};

// Manifest parsing
pub const E_MAN_001: &str = "E-MAN-001"; // missing required field
pub const E_MAN_002: &str = "E-MAN-002"; // YAML syntax error
pub const E_MAN_003: &str = "E-MAN-003"; // field type mismatch
pub const E_MAN_004: &str = "E-MAN-004"; // an invalid code_mode block

// Registry
pub const E_REG_001: &str = "E-REG-001"; // artifact not found
pub const E_REG_002: &str = "E-REG-002"; // artifact integrity check failed
pub const E_REG_003: &str = "E-REG-003"; // artifact already exists (conflict)
pub const E_REG_004: &str = "E-REG-004"; // reserved version string
pub const E_REG_005: &str = "E-REG-005"; // registry-resolved artifact conflicts with murmur.lock
pub const E_REG_006: &str = "E-REG-006"; // a source did not answer an artifact lookup (rate limited, refused, unreachable, or misconfigured)
pub const E_REG_007: &str = "E-REG-007"; // an artifact name on the command line is not scope/name
pub const E_REG_009: &str = "E-REG-009"; // a source's index states a scope the source does not own
pub const E_REG_010: &str = "E-REG-010"; // a scope's GitHub owner id is not the one recorded for it (murmur.lock, a stored payload, or compiled in for murmur)
pub const E_REG_011: &str = "E-REG-011"; // a payload's packed murmur.yaml ships a malformed models: table or tool_call_limit_secs, so the store refuses it
pub const E_REG_012: &str = "E-REG-012"; // a payload's packed murmur.yaml declares implementation: native or execution: native, so the store refuses it
pub const E_REG_013: &str = "E-REG-013"; // a tool's pinned program download could not be fetched (transport error, non-2xx status, over the size cap)
pub const E_REG_014: &str = "E-REG-014"; // a tool's pinned program download does not hash to the sha256 the tool pins
pub const E_REG_015: &str = "E-REG-015"; // a tool's pinned program download cannot be unpacked into the program store
pub const E_REG_016: &str = "E-REG-016"; // an attestation published for, or stored with, a payload does not verify against it
pub const E_REG_017: &str = "E-REG-017"; // a skill payload holds no root SKILL.md (an old lowercase skill.md layout), so the store and the launch refuse it
pub const E_REG_019: &str = "E-REG-019"; // a roster archive's packed murmur-summary.json is missing or does not match the summary its files give
pub const E_REG_020: &str = "E-REG-020"; // an artifact's requires.mur names a later mur release than the running one
pub const E_REG_021: &str = "E-REG-021"; // a preset archive holds an entry named from /, with a .. component, a symlink, two entries naming one path, or more than the decompression ceiling, so the store refuses it
pub const E_REG_018: &str = "E-REG-018"; // a scope is not in registry.scopes.allow (system, global or project config), so nothing is fetched from its source

// WIT levels
pub const E_WIT_LEVEL_001: &str = "E-WIT-LEVEL-001"; // an artifact a launch stages does not fit the WIT level this mur serves

// Formation rosters
pub const E_ROS_001: &str = "E-ROS-001"; // roster.yaml is missing, unreadable or malformed
pub const E_ROS_002: &str = "E-ROS-002"; // a roster designates no entry member, or more than one
pub const E_ROS_003: &str = "E-ROS-003"; // two roster members share one name
pub const E_ROS_004: &str = "E-ROS-004"; // a reachability rule names no member of the roster
pub const E_ROS_005: &str = "E-ROS-005"; // a reachability rule calls a member that does not serve peers
pub const E_ROS_006: &str = "E-ROS-006"; // a roster declares peer traffic and a member's door is public
pub const E_ROS_007: &str = "E-ROS-007"; // a roster member is not installed at its version, its manifest is unreadable, or its source folder cannot be run
pub const E_ROS_008: &str = "E-ROS-008"; // a reachability rule calls the entry member
pub const E_ROS_009: &str = "E-ROS-009"; // a member's model, effort or thinking is one its driver does not take
pub const E_ROS_010: &str = "E-ROS-010"; // a roster member with reads_lead cannot be lent the lead work folder read-only

// Scaffolds
pub const E_NEW_002: &str = "E-NEW-002"; // mur new --roster was given a name that is, or derives, an invalid artifact name
pub const E_NEW_003: &str = "E-NEW-003"; // the directory mur new --roster would write already exists
pub const E_NEW_004: &str = "E-NEW-004"; // inference.provider names a provider mur new --roster has no driver for
pub const E_NEW_005: &str = "E-NEW-005"; // mur new was given --index local, the global store, which is no published artifact index
pub const E_NEW_006: &str = "E-NEW-006"; // mur new could not read the artifact index it takes the versions of the artifacts it writes from
pub const E_NEW_007: &str = "E-NEW-007"; // the artifact index mur new read lists no version of an artifact it writes that fits this mur

// Capsule execution
pub const E_RUN_001: &str = "E-RUN-001"; // capsule trap
pub const E_RUN_002: &str = "E-RUN-002"; // missing linker import (WASI interface not linked)
pub const E_RUN_003: &str = "E-RUN-003"; // lock version mismatch or missing lock entry
pub const E_RUN_004: &str = "E-RUN-004"; // capsule wasm not found at expected path
pub const E_RUN_005: &str = "E-RUN-005"; // inference driver not configured in manifest
pub const E_RUN_006: &str = "E-RUN-006"; // inference driver artifact not installed, or a process harness binary was not found
pub const E_RUN_007: &str = "E-RUN-007"; // agent loop failed at runtime
pub const E_RUN_008: &str = "E-RUN-008"; // required artifact not installed locally
pub const E_RUN_009: &str = "E-RUN-009"; // system prompt file could not be read
pub const E_RUN_010: &str = "E-RUN-010"; // the door port (--port or network.internal_port) already in use
pub const E_RUN_011: &str = "E-RUN-011"; // subprocess killed for exceeding a capabilities.resources limit
pub const E_RUN_012: &str = "E-RUN-012"; // no cgroup v2 scope could be delegated on Linux
pub const E_RUN_013: &str = "E-RUN-013"; // work folder, $HOME and $TMPDIR grew past capabilities.resources.workdir_max_bytes
pub const E_RUN_014: &str = "E-RUN-014"; // a sealed session's composed root could not be built after the host probe had cleared it
pub const E_RUN_015: &str = "E-RUN-015"; // --resume and --context both given
pub const E_RUN_016: &str = "E-RUN-016"; // the resumed session's trace holds no task_start carrying a context id
pub const E_RUN_017: &str = "E-RUN-017"; // the resolved context has no conversation record on disk
pub const E_RUN_018: &str = "E-RUN-018"; // --resume-mode compact with no hook bound to on-compaction
pub const E_RUN_019: &str = "E-RUN-019"; // a session declaring capabilities.spawn.allow could not register with mur-roost
pub const E_RUN_020: &str = "E-RUN-020"; // MURMUR_SPAWNER is set to something that is not a spawner handle, or MURMUR_SPAWNER_LIFELINE to something that is not this session's spawner lifeline
pub const E_RUN_022: &str = "E-RUN-022"; // a session address names no running session on this machine
pub const E_RUN_023: &str = "E-RUN-023"; // the capsule a session address resolved to did not answer
pub const E_RUN_024: &str = "E-RUN-024"; // a session could not be ended and is still running
pub const E_RUN_025: &str = "E-RUN-025"; // an artifact with a gateway: declares no usable upstream_auth: block
pub const E_RUN_026: &str = "E-RUN-026"; // spend.machine_tokens_per_day is set and the spend ledger cannot be used
pub const E_RUN_028: &str = "E-RUN-028"; // the running-capsule record directory could not be read
pub const E_RUN_029: &str = "E-RUN-029"; // a transport: process driver exports no process interface, or a driver imports a stream interface that does not exist at the served version
pub const E_RUN_030: &str = "E-RUN-030"; // the transport: http inference driver exports the process driver interface
pub const E_RUN_032: &str = "E-RUN-032"; // a process driver could not be loaded with no grants, or described itself unusably

// E-RUN-033 (the harness ended a turn in failure), E-RUN-034 (a call into the process driver
// refused, trapped or ran out of time), E-RUN-035 (the harness went silent for the whole
// inactivity window) and E-RUN-036 (the harness could not find the session a context names) are
// defined beside the errors that raise them, because the A2A terminal status a process attempt
// writes carries the same code this renders.
pub use capsule_runtime::errors::{E_RUN_033, E_RUN_034, E_RUN_035, E_RUN_036};

pub const E_RUN_037: &str = "E-RUN-037"; // --resume-mode compact under inference.transport: process
pub const E_RUN_038: &str = "E-RUN-038"; // a spend ceiling is set against a process driver that reports no usage
pub const E_RUN_039: &str = "E-RUN-039"; // --forget-session on a capsule whose transport keeps no harness session
pub const E_RUN_040: &str = "E-RUN-040"; // the session ran and its task did not complete
pub const E_RUN_041: &str = "E-RUN-041"; // a capsule declaring control: could not write its control token
pub const E_RUN_042: &str = "E-RUN-042"; // a session has no control surface, or its control surface refused the request
pub const E_RUN_043: &str = "E-RUN-043"; // a runtime-pulled lock pin is declared as a hook, a driver, with gateway:, or bound as inference.system_prompt_artifact
pub const E_RUN_044: &str = "E-RUN-044"; // MURMUR_FORMATION_ID is set to something that is not a formation id
pub const E_RUN_045: &str = "E-RUN-045"; // a formation member did not come up, so the formation was not launched
pub const E_RUN_046: &str = "E-RUN-046"; // a formation member tried to launch a formation, its formation channel or MURMUR_FORMATION_LIFELINE is unreadable, or MURMUR_FORMATION_PEERS is in the process environment
pub const E_RUN_047: &str = "E-RUN-047"; // the capsule's bytes hash differently from the sha256 admission bound it to
pub const E_RUN_048: &str = "E-RUN-048"; // `mur token` named a session whose door is public, which minted no token
pub const E_RUN_049: &str = "E-RUN-049"; // `mur token --credential` named a credential the session did not mint
pub const E_RUN_050: &str = "E-RUN-050"; // a runtime write, read, create or removal inside the workdir met a symbolic link or the wrong kind of file
pub const E_RUN_051: &str = "E-RUN-051"; // a delegated child's --workdir is not the directory its parent created
pub const E_RUN_052: &str = "E-RUN-052"; // a driver choice has no output cap, or its driver ships a malformed models: table (an input ceiling above its window included) or tool_call_limit_secs
pub const E_RUN_053: &str = "E-RUN-053"; // the session reached its mur run --deadline, or a launch cannot enforce the deadline it was staged with
pub const E_RUN_054: &str = "E-RUN-054"; // inference.compaction.max_tokens is above the primary driver's output ceiling for the compaction model
pub const E_RUN_055: &str = "E-RUN-055"; // a driver choice's output cap, or inference.compaction.max_tokens, leaves no input budget in its context window
pub const E_RUN_056: &str = "E-RUN-056"; // the running session an address resolved to is a script capsule, which binds no door
pub const E_RUN_057: &str = "E-RUN-057"; // a computer tool is declared and a driver choice's model is vision: false
pub const E_RUN_058: &str = "E-RUN-058"; // an installed artifact ships a malformed provider_tool: block
pub const E_RUN_059: &str = "E-RUN-059"; // the unconfined stance was chosen for a capsule some source declares a containment floor for
pub const E_RUN_060: &str = "E-RUN-060"; // --unconfined was given to a launch the runtime started contained (--contained-launch or --spawn-grant-stdin)
pub const E_RUN_061: &str = "E-RUN-061"; // an installed artifact's murmur.yaml declares implementation: native or execution: native
pub const E_RUN_062: &str = "E-RUN-062"; // a staged tool ships a malformed programs: block
pub const E_RUN_063: &str = "E-RUN-063"; // the unconfined stance was chosen while mur's effective uid is 0
pub const E_RUN_064: &str = "E-RUN-064"; // mur doctor: a transport: process capsule's harness is not logged in for this user, as its process driver reads its login check
pub const E_RUN_065: &str = "E-RUN-065"; // a guest worker died or stopped answering mid-task: the task failed and the session ended
pub const E_RUN_066: &str = "E-RUN-066"; // a guest worker could not be started, or answered with the wrong protocol
pub const E_RUN_067: &str = "E-RUN-067"; // context.capsule_block.omit names a trust notice the capsule still needs: it has an input path that can carry untrusted content
pub const E_RUN_068: &str = "E-RUN-068"; // inference.model, an inference.alternates model or inference.compaction.model names a model its driver's models: table does not list, on a driver that does not declare serves_only_listed_models: false
pub const E_RUN_070: &str = "E-RUN-070"; // inference.effort, inference.thinking, an inference.alternates entry's or inference.compaction's sets a value its driver's murmur.yaml does not declare for the model
pub const E_RUN_073: &str = "E-RUN-073"; // mur run --parent-pid names no process that can be watched: nothing holds the pid, it is a zombie, or its start time cannot be read
pub const E_RUN_074: &str = "E-RUN-074"; // capabilities.spawn.dispatch: true on a launch whose lifecycle, after --lifecycle-* overrides, is not task_acceptance: queue with after_task: sleep
pub const E_RUN_075: &str = "E-RUN-075"; // a formation member's lifecycle runs more than one task at once (lifecycle.max_running above 1)

// Capability enforcement
pub const E_CAP_001: &str = "E-CAP-001"; // capabilities.network.allow entry could not be parsed
pub const E_CAP_002: &str = "E-CAP-002"; // capabilities.filesystem.scope value is not a usable workdir subpath
pub const E_CAP_003: &str = "E-CAP-003"; // host cannot meet the declared containment class
pub const E_CAP_004: &str = "E-CAP-004"; // staged_runtime declared without a sealed containment floor
pub const E_CAP_005: &str = "E-CAP-005"; // host cannot give the subprocess tree its own network namespace
pub const E_CAP_006: &str = "E-CAP-006"; // sealed capsule allowlists a script whose interpreter's package tree nothing declared reaches
pub const E_CAP_007: &str = "E-CAP-007"; // exports.files.root resolves outside the capsule workdir
pub const E_CAP_008: &str = "E-CAP-008"; // persistent capsule declares exports.peer_files without a short enough max_ttl
pub const E_CAP_009: &str = "E-CAP-009"; // capabilities.state.store does not name a usable durable store
pub const E_CAP_010: &str = "E-CAP-010"; // an artifact entry's config: block cannot be delivered as MURMUR_ARTIFACT_CONFIG
pub const E_CAP_011: &str = "E-CAP-011"; // context.record_store or --context does not name one conversation record directory
pub const E_CAP_012: &str = "E-CAP-012"; // capabilities.filesystem.read_only entry is not a usable workdir subpath
pub const E_CAP_013: &str = "E-CAP-013"; // an artifact claims the name of a tool the runtime provides itself
pub const E_CAP_014: &str = "E-CAP-014"; // a capsule in the spawn.allow closure declares an env.allow name unset in this environment
pub const E_CAP_015: &str = "E-CAP-015"; // a capsule declares an env.allow entry the capsule that spawns it does not hold
pub const E_CAP_016: &str = "E-CAP-016"; // a capabilities.env.allow entry names a variable the credential backstop strips from every guest
pub const E_CAP_018: &str = "E-CAP-018"; // a gateway: names an endpoint but binds no api_key and does not declare keyless: true
pub const E_CAP_019: &str = "E-CAP-019"; // a process driver requires a variable capabilities.env.allow does not declare
pub const E_CAP_020: &str = "E-CAP-020"; // two declared artifacts share a tool name
pub const E_CAP_021: &str = "E-CAP-021"; // a process driver's harness needs are not allowed by the capsule manifest
pub const E_CAP_022: &str = "E-CAP-022"; // an artifact imports murmur:bus but is not the artifact code_mode.repl names
/// The fix `mur run` and `mur doctor` both name for [`E_CAP_022`].
pub const E_CAP_022_HINT: &str = "murmur:bus is linked only into the runtime: tool artifact \
                                  code_mode.repl names — name this artifact in code_mode.repl, or \
                                  use a build of it that does not import murmur:bus";
pub const E_CAP_023: &str = "E-CAP-023"; // a capabilities.shell.allow entry is not a tool name a provider accepts, under transport: http

/// The hint on every `E-CAP-018` refusal, from the manifest parser and from staging alike.
pub(crate) const GATEWAY_WITHOUT_CREDENTIAL_HINT: &str =
    "set gateway.api_key: ${NAME} on this entry to have the runtime present a key, or write \
     gateway.keyless: true if this upstream takes no key — the runtime never infers keylessness \
     from the address";

/// The hint on `E-RUN-003` when no installed artifact has a name close to the one `murmur.lock`
/// has no entry for.
pub(crate) const LOCK_MISSING_ENTRY_HINT: &str =
    "run `mur install` to install and pin every artifact murmur.yaml declares";

/// The hint on `E-MAN-003` for `lifecycle.queue_depth: 0` under `task_acceptance: queue` in the
/// manifest itself.
pub(crate) const QUEUE_WITHOUT_ROOM_HINT: &str =
    "set lifecycle.queue_depth to 1 or more, or use lifecycle.task_acceptance: single to take one \
     task at a time";

/// The hint on the `E-MAN-003` refusal of a top-level `mur_version` key.
pub(crate) const TOP_LEVEL_MUR_VERSION_HINT: &str =
    "move the pin under deploy: as deploy.mur_version — only mur deploy reads it, to choose the \
     mur it installs on the target";

/// The hint on `E-BLD-007`.
const NATIVE_TOOL_BUILD_HINT: &str =
    "a tool is a WASM component: build it for wasm32-wasip2, declare the .wasm in \
     requires_files:, and remove the native declaration — a program the tool needs to run goes in \
     the capsule's capabilities.shell.allow and is started through murmur:process";

/// The hint on `E-REG-017`.
pub(crate) const SKILL_LAYOUT_HINT: &str =
    "install a newer version, built with mur build from a folder holding SKILL.md";

/// The hint on `E-BLD-009` for a `murmur.yaml` declaring `runtime: skill`.
const SKILL_MANIFEST_HINT: &str =
    "put the skill in a folder holding SKILL.md, whose front block gives name, description and \
     metadata.version, delete murmur.yaml, and run mur build <folder>";

/// The hint on `E-BLD-013`.
const PRESET_MANIFEST_HINT: &str =
    "a preset is packed by nexus; publish or install the .mur.zip nexus writes";

/// The hint on the `E-ROS-001` that `mur run --capsule` and `mur run --roster` give a preset.
pub(crate) const PRESET_RUN_HINT: &str =
    "a preset holds what nexus sets up; mur stores it and runs nothing in it";

/// The hint on `E-REG-021`.
const UNSAFE_PRESET_ENTRY_HINT: &str =
    "repack the preset so every entry is a plain file or folder under the archive root, named \
     once, within the decompression ceiling (MURMUR_MAX_ARTIFACT_DECOMPRESSED_BYTES)";

/// The hint on `E-REG-012` and `E-RUN-061`.
const NATIVE_TOOL_INSTALL_HINT: &str =
    "install a release of the artifact built as WASM \u{2014} mur build refuses the same \
     manifest with E-BLD-007";

/// `E-REG-012` for a payload whose own `murmur.yaml` declares `field: native`, refused by
/// `mur publish` or `mur install` before anything is stored or pinned. `name` is the full
/// `<scope>/<name>` the payload would be filed under.
pub(crate) fn native_tool_install_error(name: &str, version: &str, field: &str) -> CliError {
    CliError::with_hint(
        E_REG_012,
        format!(
            "{name}@{version} declares {field}: native in its murmur.yaml; murmur runs tools only \
             as WASM components, so the store refuses it"
        ),
        NATIVE_TOOL_INSTALL_HINT,
    )
}

/// `E-REG-012` when `error`, from reading the packed `murmur.yaml` of `bytes`, is the native-tool
/// refusal; `None` for any other error. `scope` is the scope the payload would be filed in.
pub(crate) fn native_payload_refusal(
    error: &murmur_artifact::ArtifactError,
    scope: &str,
    bytes: &[u8],
) -> Option<CliError> {
    let murmur_artifact::ArtifactError::Manifest(ManifestError::NativeTool { name, field }) = error
    else {
        return None;
    };
    Some(native_tool_install_error(
        &format!("{scope}/{name}"),
        &packed_version(bytes),
        field,
    ))
}

/// The `version:` the packed `murmur.yaml` of `bytes` declares, read without the checks
/// `Manifest::from_yaml_str` applies, for naming a payload that parse refused.
fn packed_version(bytes: &[u8]) -> String {
    murmur_artifact::load_manifest_yaml_from_artifact_bytes(bytes)
        .ok()
        .and_then(|yaml| serde_norway::from_str::<serde_norway::Value>(&yaml).ok())
        .and_then(|manifest| match manifest.get("version")? {
            serde_norway::Value::String(version) => Some(version.clone()),
            serde_norway::Value::Number(version) => Some(version.to_string()),
            _ => None,
        })
        .unwrap_or_else(|| "<no version>".to_string())
}

/// `E-RUN-061` for an installed artifact whose own `murmur.yaml` declares `field: native`,
/// refused by a launch before any session starts and by `mur doctor`.
pub(crate) fn native_tool_launch_error(artifact: &str, field: &str) -> CliError {
    CliError::with_hint(
        E_RUN_061,
        format!(
            "installed artifact {artifact} declares {field}: native in its murmur.yaml; murmur \
             runs tools only as WASM components"
        ),
        format!(
            "remove {artifact} from the store and from murmur.yaml's artifacts:, or install a \
             release of it built as WASM \u{2014} mur build refuses the same manifest with \
             E-BLD-007"
        ),
    )
}

// Build lints
pub const E_BLD_001: &str = "E-BLD-001"; // artifact name is not a valid identifier
pub const E_BLD_002: &str = "E-BLD-002"; // requires_files entry is unsafe or collides in the archive
pub const E_BLD_003: &str = "E-BLD-003"; // packed entry set is not a launchable payload
pub const E_BLD_004: &str = "E-BLD-004"; // artifact manifest declares a retired block name
pub const E_BLD_005: &str = "E-BLD-005"; // driver manifest's models: table is malformed or on a non-driver
pub const E_BLD_006: &str = "E-BLD-006"; // artifact manifest's provider_tool: block is malformed or on a driver, hook or skill
pub const E_BLD_007: &str = "E-BLD-007"; // artifact manifest declares implementation: native or execution: native
pub const E_BLD_008: &str = "E-BLD-008"; // artifact manifest's programs: block names a need by host path, is malformed, or is on a driver, hook or skill
pub const E_BLD_009: &str = "E-BLD-009"; // skill folder does not follow the Agent Skills standard
pub const E_BLD_010: &str = "E-BLD-010"; // artifact manifest's auth: block is malformed
pub const E_BLD_012: &str = "E-BLD-012"; // a roster folder's private member cannot be packed: outside the folder, no murmur.yaml or murmur.lock, an unpinned artifact or one with its own source:
pub const E_BLD_011: &str = "E-BLD-011"; // artifact manifest's auth: needs an api_key or oauth2 key and has no upstream_auth: block
pub const E_BLD_013: &str = "E-BLD-013"; // a folder's murmur.yaml declares runtime: preset, which nexus packs and mur build does not

// Host I/O
pub const E_IO_001: &str = "E-IO-001"; // file or directory not found
pub const E_IO_002: &str = "E-IO-002"; // permission denied (host, not capsule)
pub const E_IO_003: &str = "E-IO-003"; // general I/O error
pub const E_IO_004: &str = "E-IO-004"; // HOME cannot hold ~/.murmur
pub const E_IO_005: &str = "E-IO-005"; // mur build-cache add was given a lockfile that is not a regular file, or a source that is not a Cargo target folder or lies inside ~/.murmur

// Artifact index
pub const E_IDX_001: &str = "E-IDX-001"; // a file in the directory given to mur index cannot be indexed, or the directory holds no .mur.zip
pub const E_IDX_002: &str = "E-IDX-002"; // an artifact index is not a schema 1 index this mur can read
pub const E_IDX_003: &str = "E-IDX-003"; // mur index was not told a usable source: --repo or --release unusable, or --merge names another scope

/// The hint on the `E-IDX-002` refusal of an artifact index in a format before schema 1.
pub(crate) const SUPERSEDED_INDEX_HINT: &str =
    "its publisher regenerates it with `mur index <dir> --repo <owner>/<repo> --release <tag>`";

// Conversation records
pub const E_CNV_001: &str = "E-CNV-001"; // no such record store or context id
pub const E_CNV_002: &str = "E-CNV-002"; // context id is present under more than one record store
pub const E_CNV_003: &str = "E-CNV-003"; // --keep is not a usable number of messages to keep
pub const E_CNV_004: &str = "E-CNV-004"; // truncating would leave the record breaking a structural rule
pub const E_CNV_005: &str = "E-CNV-005"; // mur conversation rm --all names no capsule: no murmur.yaml here, no --manifest, no --record
pub const E_CNV_006: &str = "E-CNV-006"; // mur conversation rm --all while the capsule, or one named like its record store, is running
pub const E_CNV_007: &str = "E-CNV-007"; // mur conversation rm --all was not confirmed

// Config
#[cfg(feature = "beta-mur-new")]
pub const E_CFG_001: &str = "E-CFG-001"; // inference provider not configured; wizard requires TTY
pub const E_CFG_002: &str = "E-CFG-002"; // `mur config set` or `mur config get` given a key it does not write or read: an unknown key, a key the config file holds that is edited by hand, or a secret `get` does not print
pub const E_CFG_003: &str = "E-CFG-003"; // registry: in a config file cannot be used: a removed key, a repo that is not <owner>/<repo>, a reserved scope claimed, two sources for one scope, or a registry.scopes.allow entry that is no scope; or /etc/murmur/config.yaml holds more than registry.scopes.allow
pub const E_CFG_004: &str = "E-CFG-004"; // a host_paths entry is malformed, named outside ~/.murmur/config.yaml, or cannot be honoured on this host
pub const E_CFG_005: &str = "E-CFG-005"; // a project config says containment: unconfined, which only the global config may
pub const E_CFG_006: &str = "E-CFG-006"; // mur config set given a value its key cannot hold
pub const E_CFG_007: &str = "E-CFG-007"; // an oauth: entry in ~/.murmur/config.yaml cannot be used: a name that is no credential name, an unknown key, a token_url that is not https (or http to loopback) or holds user info, a query or a fragment, a missing or non-string client_id, a client_secret that is not a ${NAME} reference, or a scope that is not one non-empty word

// Sign in (`mur auth`)
pub const E_AUTH_001: &str = "E-AUTH-001"; // a mur auth NAME cannot be used for the command: not a credential name, no oauth.NAME entry, login without authorize_url, or a client_secret reference set nowhere
pub const E_AUTH_002: &str = "E-AUTH-002"; // the sign-in callback failed the check: wrong, missing or repeated state, wrong path or method
pub const E_AUTH_003: &str = "E-AUTH-003"; // no sign-in callback arrived before mur auth login --timeout
pub const E_AUTH_004: &str = "E-AUTH-004"; // the provider refused or did not complete the sign in: error on the callback, no code, the token endpoint refused or could not be reached, or returned no access or refresh token
pub const E_AUTH_005: &str = "E-AUTH-005"; // mur auth import input is not one refresh token
pub const E_AUTH_006: &str = "E-AUTH-006"; // mur auth login --artifact finds no sign-in declaration
pub const E_AUTH_007: &str = "E-AUTH-007"; // mur auth configure input is not one whole, valid oauth: entry: a missing token_url or client_id, a value the section refuses, a client secret that is not a credential name, a malformed --authorize-param, or stdin that is not one JSON object of at most 64 KiB; nothing was written
pub const E_AUTH_008: &str = "E-AUTH-008"; // mur auth configure found an oauth.NAME entry already in ~/.murmur/config.yaml; nothing was written, --force replaces it

#[derive(Debug, Clone)]
pub struct CliError {
    pub code: &'static str,
    pub message: String,
    pub hint: Option<String>,
}

impl CliError {
    pub fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            hint: None,
        }
    }

    pub fn with_hint(
        code: &'static str,
        message: impl Into<String>,
        hint: impl Into<String>,
    ) -> Self {
        Self {
            code,
            message: message.into(),
            hint: Some(hint.into()),
        }
    }
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "error[{}]: {}", self.code, self.message)?;
        if let Some(hint) = &self.hint {
            write!(f, "\n  hint: {}", hint)?;
        }
        Ok(())
    }
}

impl std::error::Error for CliError {}

/// `E-CAP-003`'s hint, chosen by why the floor is unmet: a capsule-side cause no host can fix
/// names the change to the capsule's launch, and only a host shortfall names another host.
fn containment_floor_hint(
    cause: capsule_runtime::containment::ShortfallCause,
    declared: murmur_artifact::ContainmentClass,
    achieved: murmur_artifact::ContainmentClass,
) -> String {
    use capsule_runtime::containment::ShortfallCause;
    const WHERE_THE_FLOOR_IS: &str = "(capabilities.containment in murmur.yaml, containment in \
                                      .murmur/config.yaml, or --containment)";
    match cause {
        ShortfallCause::InsideWorkdir => format!(
            "run with a --workdir that does not contain ~/.murmur, or lower the declared floor to \
             'advisory' {WHERE_THE_FLOOR_IS}"
        ),
        ShortfallCause::WorkdirExec => format!(
            "set capabilities.filesystem.workdir_exec to false, or lower the declared floor to \
             'advisory' {WHERE_THE_FLOOR_IS}"
        ),
        ShortfallCause::Host => format!(
            "lower the declared floor to '{achieved}' {WHERE_THE_FLOOR_IS}, or run on a host that \
             provides '{declared}'"
        ),
    }
}

/// Where an `E-RUN-050` refusal was met, which decides what its hint tells the user to fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefusedPlace {
    /// The workdir, where the user's files and a session's work folder are.
    Workdir,
    /// mur's records directory, `~/.murmur/records`, where every entry is a directory mur made.
    Records,
}

impl RefusedPlace {
    /// [`Self::Records`] for a path under [`capsule_runtime::records_dir_root`] — the absolute
    /// path a run's records-directory refusal names — and [`Self::Workdir`] for any other.
    pub(crate) fn of(refused_at: &str) -> Self {
        match capsule_runtime::records_dir_root() {
            Ok(root) if Path::new(refused_at).starts_with(&root) => Self::Records,
            _ => Self::Workdir,
        }
    }
}

/// The `E-RUN-050` hint for a link or wrong file type found at `refused_at`, in `place`.
pub(crate) fn path_refused_hint(place: RefusedPlace, refused_at: &str) -> String {
    match place {
        RefusedPlace::Workdir => format!(
            "the runtime never follows a link inside the workdir; replace {refused_at} with a \
             regular file or directory, or remove it, and run again"
        ),
        RefusedPlace::Records => format!(
            "{refused_at} is in mur's records directory, where mur never follows a link; remove \
             it, or replace it with the directory it stands in for, and run again"
        ),
    }
}

/// `E-CFG-004` for a `host_paths` entry that cannot be honoured, naming the entry, with the
/// file the key belongs in.
pub(crate) fn host_path_refusal_to_cli(
    refusal: &capsule_runtime::host_paths::HostPathRefusal,
) -> CliError {
    CliError::with_hint(
        E_CFG_004,
        format!("~/.murmur/config.yaml: {refusal}"),
        format!(
            "fix or remove this entry under host_paths: in ~/.murmur/config.yaml; mur run refuses \
             a host folder it cannot honour rather than launch without it — see {}",
            murmur_artifact::diagnostic_link("E-CFG-004")
        ),
    )
}

/// `E-ROS-010` for a lead work folder a `reads_lead` member cannot be lent read-only.
pub(crate) fn lead_folder_refusal_to_cli(
    refusal: &capsule_runtime::lead_folder::LeadFolderRefusal,
) -> CliError {
    CliError::with_hint(
        E_ROS_010,
        refusal.to_string(),
        format!(
            "run the formation at `scoped` or `sealed`, from a lead folder outside /, /tmp and \
             the system paths, with no read-write host_paths entry over it; or remove \
             `reads_lead` from the member in roster.yaml — see {}",
            murmur_artifact::diagnostic_link("E-ROS-010")
        ),
    )
}

/// `E-CFG-007` for an `oauth:` entry in the config file at `path` that cannot be used, naming the
/// entry and the field. A `client_secret` refusal's hint says to write a `${NAME}` reference.
pub(crate) fn oauth_refusal_to_cli(
    path: &Path,
    refusal: &capsule_runtime::oauth_config::OAuthRefusal,
) -> CliError {
    let fix = if refusal.field.as_deref() == Some("client_secret") {
        format!(
            "write `client_secret: ${{NAME}}` in {} and keep the secret itself under \
             credentials.NAME in that file or in the environment variable NAME",
            path.display()
        )
    } else {
        format!(
            "fix or remove this entry under oauth: in {}; every command that reads the merged \
             config checks the section first",
            path.display()
        )
    };
    CliError::with_hint(
        E_CFG_007,
        format!("{}: {refusal}", path.display()),
        format!(
            "{fix} — see {}",
            murmur_artifact::diagnostic_link("E-CFG-007")
        ),
    )
}

/// `E-IO-004` for a `HOME` that cannot hold `~/.murmur`: the cause, and what to set.
pub(crate) fn home_unusable(error: &capsule_runtime::HomeUnusable) -> CliError {
    CliError::with_hint(
        E_IO_004,
        error.to_string(),
        capsule_runtime::HOME_UNUSABLE_HINT,
    )
}

impl From<capsule_runtime::HomeUnusable> for CliError {
    fn from(error: capsule_runtime::HomeUnusable) -> Self {
        home_unusable(&error)
    }
}

/// `E-RUN-052`, `E-RUN-054` for a compaction cap above its ceiling, `E-RUN-055` for no input
/// budget, or `E-RUN-068` for a model the driver does not serve, for a launch staging refused and
/// for the fix `mur doctor` reports.
pub(crate) fn model_limits_error(
    error: &capsule_runtime::model_limits::ModelLimitsError,
) -> CliError {
    use capsule_runtime::model_limits::ModelLimitsError;
    let (code, hint) = match error {
        ModelLimitsError::UnservedModel { field, model, .. } => (
            E_RUN_068,
            format!(
                "set {field} to one of the models the driver serves, or use a driver that serves \
                 '{model}' — see {}",
                murmur_artifact::diagnostic_link("E-RUN-068")
            ),
        ),
        ModelLimitsError::NoOutputCap { .. } => (
            E_RUN_052,
            "set inference.max_tokens to the model's output cap, or use a release of the driver \
             whose murmur.yaml lists the model under models:"
                .to_string(),
        ),
        ModelLimitsError::MalformedTable { .. } => (
            E_RUN_052,
            "the driver's own murmur.yaml is at fault; use a release of the driver whose models: \
             table and tool_call_limit_secs are well formed"
                .to_string(),
        ),
        ModelLimitsError::CompactionCapAboveCeiling { ceiling, .. } => (
            E_RUN_054,
            format!(
                "lower inference.compaction.max_tokens to at most {ceiling}, or remove it to use \
                 the driver's ceiling"
            ),
        ),
        ModelLimitsError::NoInputBudget { .. } => (
            E_RUN_055,
            "lower inference.max_tokens below the context window, or raise context.max_tokens \
             above the output cap"
                .to_string(),
        ),
        ModelLimitsError::CompactionNoInputBudget { window, .. } => (
            E_RUN_055,
            format!("lower inference.compaction.max_tokens below {window}"),
        ),
    };
    CliError::with_hint(code, error.to_string(), hint)
}

/// `E-RUN-070` for an `effort` or `thinking` the serving driver does not declare, as `mur run`
/// and `mur doctor` report it.
pub(crate) fn inference_settings_error(
    error: &capsule_runtime::inference_settings::InferenceSettingsError,
) -> CliError {
    use capsule_runtime::inference_settings::InferenceSettingsError;
    let hint = match error {
        InferenceSettingsError::Undeclared { field, .. } => format!(
            "set {field} to one of the values the driver takes, or remove it to use the \
             provider's default — see {}",
            murmur_artifact::diagnostic_link("E-RUN-070")
        ),
        InferenceSettingsError::MalformedDeclaration { .. } => format!(
            "the driver's own murmur.yaml is at fault; use a release of the driver whose effort \
             and thinking declarations are well formed — see {}",
            murmur_artifact::diagnostic_link("E-RUN-070")
        ),
    };
    CliError::with_hint(E_RUN_070, error.to_string(), hint)
}

impl From<RuntimeError> for CliError {
    fn from(error: RuntimeError) -> Self {
        match error {
            RuntimeError::HomeUnusable(error) => home_unusable(&error),
            RuntimeError::CapsuleTrap(message) => {
                if message.contains("matching implementation was not found in the linker") {
                    linker_error_from_message(&message)
                } else {
                    CliError::new(E_RUN_001, format!("capsule execution trapped: {message}"))
                }
            }
            RuntimeError::CapsuleDeadlineExceeded { seconds } => CliError::with_hint(
                E_RUN_001,
                format!("capsule execution exceeded its {seconds}s deadline and was interrupted"),
                "the capsule ran longer than capabilities.limits.deadline_seconds — check for an \
                 unbounded loop, or raise that limit in murmur.yaml if the work genuinely needs longer",
            ),
            RuntimeError::CapsuleResourceLimit { message } => CliError::with_hint(
                E_RUN_001,
                format!("capsule execution exceeded its configured resource limits: {message}"),
                "the capsule requested more memory or table space than capabilities.limits allows — \
                 check for a runaway allocation, or raise the limit in murmur.yaml",
            ),
            // The three host-process (OS-level) resource bounds, kept distinct from E-RUN-001's
            // WASM-guest limits above: those fire from a wasmtime trap inside the store, these
            // from rlimits, a cgroup, or the workdir check applied to shell subprocesses.
            // Delegate to the RuntimeError Display text so the message can't drift from
            // capsule-runtime's errors.rs — see the ToolExportMissing precedent below.
            error @ RuntimeError::ShellResourceLimitExceeded { .. } => CliError::with_hint(
                E_RUN_011,
                error.to_string(),
                "the subprocess crossed a host resource ceiling — raise that field under \
                 capabilities.resources in murmur.yaml if the work genuinely needs more, or fix \
                 the runaway that hit it",
            ),
            // Carries no code of its own: the plan scheduler this refusal comes from has no `mur`
            // subcommand behind it, so it reaches a person only through the generic run failure.
            error @ RuntimeError::ToolDataPathRefused { .. } => CliError::with_hint(
                E_RUN_001,
                error.to_string(),
                "a tool answered with a file the host may not read — data_path is resolved beneath \
                 the work folder and symlinks out of it are refused; have the tool write its \
                 output under that folder",
            ),
            // The hint is the fix for the cause the message names, found on this host.
            RuntimeError::CgroupDelegationUnavailable {
                reason,
                cause,
                fix,
            } => {
                let hint = fix.clone();
                let message = RuntimeError::CgroupDelegationUnavailable { reason, cause, fix };
                CliError::with_hint(E_RUN_012, message.to_string(), hint)
            }
            // Distinct from E-CAP-003 on purpose: that one is a pre-launch refusal by a host that
            // never claimed to offer `sealed`, so the remedy is to lower the floor or move hosts.
            // This one is a host that cleared the probe and then failed to build the root, so the
            // remedy is to look at what moved underneath it.
            error @ RuntimeError::SealedRootConstructionFailed { .. } => CliError::with_hint(
                E_RUN_014,
                error.to_string(),
                concat!(
                    "the host cleared the sealed probe at launch and then failed to construct the \
                     composed root — check that the mount namespace was not restricted mid-session \
                     (AppArmor profile reloaded, container policy changed), re-run `mur run \
                     --explain-scope` to re-probe, and see ",
                    murmur_artifact::docs_reference_url!("containment/#field-containment")
                ),
            ),
            error @ RuntimeError::WorkdirSizeExceeded { .. } => CliError::with_hint(
                E_RUN_013,
                error.to_string(),
                "raise capabilities.resources.workdir_max_bytes in murmur.yaml if the capsule \
                 legitimately writes this much, or find what is filling the workdir",
            ),
            RuntimeError::DoorKeyFile { path, reason, fix } => CliError::with_hint(
                E_IO_003,
                RuntimeError::DoorKeyFile {
                    path,
                    reason,
                    fix: String::new(),
                }
                .to_string(),
                fix,
            ),
            RuntimeError::ArtifactNotFound { name, version } => CliError::with_hint(
                E_REG_001,
                format!("artifact {name}@{version} is not in the store"),
                format!("install it: mur install {name}@{version}"),
            ),
            RuntimeError::ArtifactIntegrityFailed { name, version } => CliError::with_hint(
                E_REG_002,
                format!("artifact integrity check failed for {name}@{version}"),
                "artifact on disk does not match murmur.lock — re-publish or delete the lock",
            ),
            RuntimeError::LockMissingEntry { name } => CliError::with_hint(
                E_RUN_003,
                format!("murmur.lock missing artifact entry for '{name}'"),
                LOCK_MISSING_ENTRY_HINT,
            ),
            RuntimeError::LockVersionMismatch {
                name,
                requested,
                pinned,
            } => CliError::new(
                E_RUN_003,
                format!(
                    "lockfile version mismatch for '{name}': manifest requested {requested}, lock pinned {pinned}"
                ),
            ),
            // Staging refuses this before any session directory, credential lookup or registry
            // resolution, so the operator has nothing to clean up — only the pin to adopt or the
            // role to drop.
            RuntimeError::RuntimeOriginNotDeclarable {
                ref name,
                ref version,
                declared_as,
                ..
            } => {
                // The system-prompt binding lives under `inference:`, not on the artifact's own
                // entry, so it is the one role whose remedy names a different place.
                let remedy = if declared_as == "inference.system_prompt_artifact" {
                    "stop binding it as inference.system_prompt_artifact in murmur.yaml".to_string()
                } else {
                    format!("remove {declared_as} from its murmur.yaml entry")
                };
                let hint = format!(
                    "run `mur install {name}@{version}` to adopt the pin as operator-declared, or \
                     {remedy}"
                );
                CliError::with_hint(E_RUN_043, error.to_string(), hint)
            }
            RuntimeError::ArtifactArchive {
                name,
                version,
                message,
            } => CliError::new(
                E_IO_003,
                format!("failed to read artifact archive for {name}@{version}: {message}"),
            ),
            RuntimeError::ToolComponentCompile {
                name,
                version,
                message,
            } => CliError::new(
                E_RUN_001,
                format!("failed to compile component for {name}@{version}: {message}"),
            ),
            RuntimeError::CapsuleCompile(message) => {
                CliError::new(E_RUN_001, format!("failed to compile capsule component: {message}"))
            }
            RuntimeError::WorkdirPathRefused { refusal } => CliError::with_hint(
                E_RUN_050,
                refusal.to_string(),
                path_refused_hint(RefusedPlace::of(&refusal.refused_at), &refusal.refused_at),
            ),
            error @ RuntimeError::WorkdirIdentityMismatch { .. } => CliError::with_hint(
                E_RUN_051,
                error.to_string(),
                "the delegating capsule's child work folder in children/ changed between the \
                 directory's creation and this launch; nothing was written"
                    .to_string(),
            ),
            error @ (RuntimeError::RuntimeDirUnavailable { .. }
            | RuntimeError::RecordsDirUnavailable { .. }) => {
                CliError::new(E_IO_003, error.to_string())
            }
            RuntimeError::CreateWorkdir { path, source } => CliError::new(
                E_IO_003,
                format!("failed to create workdir at {path}: {source}"),
            ),
            error @ RuntimeError::ToolNameNotAComponent { .. } => {
                CliError::new(E_MAN_003, error.to_string())
            }
            RuntimeError::WriteToolManifest { path, source } => CliError::new(
                E_IO_003,
                format!("failed to write tool manifest at {path}: {source}"),
            ),
            RuntimeError::SystemPromptFileRead { path, source } => CliError::new(
                E_RUN_009,
                format!("failed to read inference.system_prompt_file at {path}: {source}"),
            ),
            RuntimeError::CompactionSystemPromptFileRead { path, source } => CliError::new(
                E_RUN_009,
                format!(
                    "failed to read inference.compaction.system_prompt_file at {path}: {source}"
                ),
            ),
            RuntimeError::SystemPromptArtifactRead { name, source } => CliError::new(
                E_RUN_009,
                format!(
                    "inference.system_prompt_artifact '{name}': SKILL.md not found or unreadable \
                     ({source}); ensure the skill is declared in artifacts: and was staged"
                ),
            ),
            RuntimeError::SkillSourceNotFound { path } => CliError::new(
                E_IO_001,
                format!("skill source path not found: {path}"),
            ),
            RuntimeError::SkillSourceMissingSkillMd { path } => CliError::new(
                E_IO_001,
                format!("skill source directory '{path}' contains no SKILL.md"),
            ),
            RuntimeError::SkillSourceRead { path, source } => CliError::new(
                E_IO_003,
                format!("failed to read skill source at {path}: {source}"),
            ),
            RuntimeError::SkillSourceRefused { message, hint } => CliError::with_hint(
                E_BLD_002,
                format!("skill source refused: {message}"),
                hint,
            ),
            RuntimeError::SkillSourceNotStandard { message, hint } => {
                CliError::with_hint(E_BLD_009, message, hint)
            }
            RuntimeError::ToolSourceRefused(refusal) => {
                let capsule_runtime::ToolSourceRefusal {
                    name,
                    folder,
                    error,
                } = *refusal;
                let refused = CliError::from(error);
                CliError {
                    message: format!("local tool '{name}' ({folder}): {}", refused.message),
                    ..refused
                }
            }
            error @ RuntimeError::ToolSourceInPackage { .. } => CliError::with_hint(
                E_MAN_003,
                error.to_string(),
                "run the capsule from its project with `mur run --manifest`, or install the tool \
                 and name it by version",
            ),
            error @ RuntimeError::SkillArtifactLayout { .. } => {
                CliError::with_hint(E_REG_017, error.to_string(), SKILL_LAYOUT_HINT)
            }
            RuntimeError::InvalidNetworkAllowEntry { entry, message } => CliError::new(
                E_CAP_001,
                format!("invalid network allow entry '{entry}': {message}"),
            ),
            RuntimeError::InvalidFilesystemScope { scope, message } => CliError::new(
                E_CAP_002,
                format!("invalid filesystem scope '{scope}': {message}"),
            ),
            RuntimeError::InvalidReadOnlyPath { path, message } => CliError::new(
                E_CAP_012,
                format!("invalid read-only path '{path}': {message}"),
            ),
            // Both halves of the reserved-name rule land on one code: an operator seeing either
            // has the same manifest problem — a name that belongs to the runtime is being used for
            // something else. The hint names the two remedies rather than the containment ladder,
            // because no grant makes a colliding name reachable.
            error @ RuntimeError::ReservedToolName { .. } => CliError::with_hint(
                E_CAP_013,
                error.to_string(),
                concat!(
                    "the runtime answers these names itself, so an artifact under one of them \
                     would be shadowed at dispatch whatever the tool allowlist said. Rename the \
                     artifact, or drop the dependency if the runtime-provided tool is what you \
                     wanted — see ",
                    murmur_artifact::docs_reference_url!("runtime-provided-tools/")
                ),
            ),
            error @ RuntimeError::DuplicateToolName { .. } => CliError::with_hint(
                E_CAP_020,
                error.to_string(),
                format!(
                    "declare one of them: the model calls each artifact by the part of its name \
                     after the '/', so two scopes cannot both serve one tool name in a capsule \
                     — see {}",
                    murmur_artifact::diagnostic_link("E-CAP-020")
                ),
            ),
            error @ RuntimeError::EnvAllowStrippedByBackstop { .. } => CliError::with_hint(
                E_CAP_016,
                error.to_string(),
                format!(
                    "remove these entries from capabilities.env.allow. No manifest setting exempts \
                     a name from the credential backstop, and a provider key never belongs in \
                     env.allow: the runtime presents it itself through the artifact's \
                     gateway.api_key — see {}",
                    murmur_artifact::diagnostic_link("E-CAP-016")
                ),
            ),
            error @ RuntimeError::ProviderToolNameRefused { .. } => CliError::with_hint(
                E_CAP_023,
                error.to_string(),
                format!(
                    "remove these entries from capabilities.shell.allow, declare a code mode tool \
                     (code_mode.repl) with code_mode.tools_visible: false so the model is offered \
                     only that tool and these names are never sent, or run the capsule under \
                     inference.transport: process, where these names are not checked. murmur does \
                     not rename shell tools — see {}",
                    murmur_artifact::diagnostic_link("E-CAP-023")
                ),
            ),
            RuntimeError::HostPathRefused(refusal) => host_path_refusal_to_cli(&refusal),
            RuntimeError::LeadFolderRefused { refusal, tier } => CliError {
                message: format!("{refusal} (the applied tier is {tier})"),
                ..lead_folder_refusal_to_cli(&refusal)
            },
            error @ RuntimeError::RuntimeProvidedToolNotReserved { .. } => CliError::with_hint(
                E_CAP_013,
                error.to_string(),
                concat!(
                    "this is a runtime defect rather than a manifest one: a runtime-provided tool \
                     was written under a name no artifact is stopped from claiming — see ",
                    murmur_artifact::docs_reference_url!("runtime-provided-tools/")
                ),
            ),
            // One code for every shape rule the config channel enforces, because they are one
            // operator problem — a declared block that cannot be delivered — and the message
            // already names the artifact and the rule that was broken. The hint points at the
            // block, never at the containment ladder: config grants nothing, so no floor change
            // makes a malformed one launch.
            error @ RuntimeError::InvalidArtifactConfig { .. } => CliError::with_hint(
                E_CAP_010,
                error.to_string(),
                format!(
                    "config: on an artifact entry must be a mapping with string keys that \
                     serializes to at most {MAX_ARTIFACT_CONFIG_BYTES} bytes of JSON; it is \
                     delivered to that artifact alone as MURMUR_ARTIFACT_CONFIG. Omit the key \
                     entirely to deliver no variable, and keep secrets out of it — see {}",
                    murmur_artifact::docs_reference_url!("manifest/#artifact-config")
                ),
            ),
            // Both resume refusals arrive from staging, before this launch's session directory
            // exists, so the hints can point the operator at a different flag rather than at a
            // half-created run.
            error @ RuntimeError::ResumeRecordMissing { .. } => CliError::with_hint(
                E_RUN_017,
                error.to_string(),
                concat!(
                    "a session is resumable only if its capsule kept something to continue it \
                     with: a conversation record under transport: http, or a harness-session.json \
                     under transport: process. Either way context.record: off keeps neither, and \
                     a capsule that declares lifecycle.conversation: stateless keeps a record only \
                     with context.record: on or a hook granted capabilities.conversation.read. Run \
                     `mur trace show <session>` to see what that session did, and omit --resume to \
                     start a fresh conversation — see ",
                    murmur_artifact::docs_reference_url!("cli/")
                ),
            ),
            error @ RuntimeError::ResumeCompactUnsupportedTransport => CliError::with_hint(
                E_RUN_037,
                error.to_string(),
                concat!(
                    "use --resume-mode full, which hands the harness the session id this context \
                     already has and lets it answer from everything it was told — see ",
                    murmur_artifact::docs_reference_url!("cli/")
                ),
            ),
            error @ RuntimeError::ResumeCompactionHookMissing => CliError::with_hint(
                E_RUN_018,
                error.to_string(),
                concat!(
                    "declare a hook artifact whose binding is on-compaction (or all) with \
                     commit_policy: replace-context, or use --resume-mode full, which loads the \
                     record verbatim and needs no hook — see ",
                    murmur_artifact::docs_reference_url!("cli/")
                ),
            ),
            // A record path is built from two operator-supplied segments, and both refuse here.
            // Kept off `E-CAP-009` on purpose: that one points at `capabilities.state.store` and
            // `~/.murmur/state/`, and an operator who wrote neither would go looking for a block
            // they never declared.
            error @ RuntimeError::InvalidConversationRecord { .. } => CliError::with_hint(
                E_CAP_011,
                error.to_string(),
                concat!(
                    "context.record_store names one directory under ~/.murmur/conversations/, and \
                     --context names one directory beneath that, so each must be a single path \
                     segment. Omit context.record_store to use the capsule name, and omit \
                     --context to get a fresh id per task — see ",
                    murmur_artifact::docs_reference_url!("manifest/#field-context")
                ),
            ),
            // Both arms below are the same operator problem — a declared store that does not
            // resolve to a usable directory — so they share one code, and both hints point at the
            // store name and at `~/.murmur/state/`. Never at the containment ladder: a state store
            // is not a containment shortfall, and no floor change makes one appear.
            error @ RuntimeError::InvalidStateStore { .. } => CliError::with_hint(
                E_CAP_009,
                error.to_string(),
                concat!(
                    "capabilities.state.store names one directory under ~/.murmur/state/, so it \
                     must be a single path segment: no '/', no '.' or '..', not absolute, and not \
                     starting with a dot. Omit `store:` to use the capsule name — see ",
                    murmur_artifact::docs_reference_url!("workdir/#state-store")
                ),
            ),
            error @ RuntimeError::StateStoreUnavailable { .. } => CliError::with_hint(
                E_CAP_009,
                error.to_string(),
                concat!(
                    "a capsule declaring capabilities.state keeps its store under ~/.murmur/state/: \
                     make sure that directory can be created as a 0700 directory — see ",
                    murmur_artifact::docs_reference_url!("workdir/#state-store")
                ),
            ),
            // Delegate the message to the RuntimeError Display text so the declared/achieved
            // pair and the missing-mechanism reason cannot drift from capsule-runtime's
            // `containment` module, which is what actually decided the refusal.
            error @ RuntimeError::ContainmentFloorUnmet {
                declared,
                achieved,
                cause,
                ..
            } => {
                let hint = containment_floor_hint(cause, declared, achieved);
                CliError::with_hint(E_CAP_003, error.to_string(), hint)
            }
            // An export is a disclosure, not a grant, so this is not a containment shortfall and
            // no floor change fixes it: the root itself names somewhere outside the capsule. The
            // hint therefore points at the path, never at the containment ladder.
            error @ RuntimeError::ExportRootOutsideWorkdir { .. } => CliError::with_hint(
                E_CAP_007,
                error.to_string(),
                concat!(
                    "point the export root at a directory inside the capsule workdir. A root that \
                     already exists as a symlink out of the workdir is refused whole rather than \
                     followed — see ",
                    murmur_artifact::docs_reference_url!("resource-plane/")
                ),
            ),
            // The remedy is never "declare a longer handle lifetime", so the hint does not offer
            // one: a consumer that needs bytes after teardown wants the workdir read again, not a
            // credential that outlives the process that could verify it.
            error @ RuntimeError::PersistentCapsuleNeedsHandleTtl { .. } => CliError::with_hint(
                E_CAP_008,
                error.to_string(),
                concat!(
                    "declare `exports.peer_files.max_ttl: 15m` or shorter, or drop \
                     `lifecycle.after_task: sleep` so teardown bounds every handle instead. A \
                     consumer that needs these bytes after the capsule is gone should have the \
                     operator relaunch the runtime against the still-present workdir and request \
                     again — see ",
                    murmur_artifact::docs_reference_url!("resource-plane/")
                ),
            ),
            // Decided on the declared floor alone, like E-CAP-004 below, so its remedy is to raise
            // the floor; it shares E-CAP-003 because the floor a provider tool needs is not met.
            error @ RuntimeError::ProviderToolRequiresSealed { host_can_back, .. } => {
                let host = if host_can_back == murmur_artifact::ContainmentClass::Sealed {
                    "this host can back 'sealed'".to_string()
                } else {
                    format!(
                        "this host can back '{host_can_back}', so the capsule also needs a host \
                         that provides 'sealed'"
                    )
                };
                CliError::with_hint(
                    E_CAP_003,
                    error.to_string(),
                    format!(
                        "set `capabilities.containment: sealed` in murmur.yaml (or pass \
                         `--containment sealed`); {host} — see {}",
                        murmur_artifact::docs_reference_url!("containment/#provider-tools")
                    ),
                )
            }
            // Distinct from E-CAP-003 above, and the remedies point in opposite directions: that
            // one means the host is too weak for the declared floor (lower it, or move hosts),
            // this one means the capsule's own declaration is too weak for what it asked for
            // (raise it, or drop the grant). Deciding it on the declared floor alone is why this
            // fires identically on a host that could deliver `sealed`.
            error @ RuntimeError::StagedRuntimeRequiresSealed { .. } => CliError::with_hint(
                E_CAP_004,
                error.to_string(),
                concat!(
                    "set `capabilities.containment: sealed` in murmur.yaml (or pass `--containment \
                     sealed`) so the capsule gets a composed root to stage the runtime into, or \
                     remove the capabilities.shell.staged_runtime grant. Run `mur run \
                     --explain-scope` to see the declared grants and whether this host can back \
                     `sealed` — see ",
                    murmur_artifact::docs_reference_url!("containment/#field-staged-runtime")
                ),
            ),
            // Sits next to E-CAP-004 and is deliberately not it: that one means a grant was
            // declared at too low a floor (raise the floor, or drop the grant), this one means the
            // floor is already `sealed` and no grant was declared at all for a script that needs
            // one (add a grant). Handing an operator E-CAP-004's "raise the floor" advice here
            // would send them to change the one thing that is already correct.
            error @ RuntimeError::ShellBinaryPackageUnreachable { .. } => CliError::with_hint(
                E_CAP_006,
                error.to_string(),
                format!(
                    "if this command also has a module form, prefer it: allowlist the interpreter \
                     and invoke the module through it — `python3 -m pytest` in place of `pytest` — \
                     which runs the same code and needs no grant at all when the interpreter is \
                     the distro's, because a `/usr/bin` interpreter already resolves under a fixed \
                     sealed runtime path. `node`, `ruby` and `perl` all have the same form; murmur \
                     does not check whether one exists here, so read the command's own docs. If it \
                     has none — a wrapper script with no module entry point, or a case where that \
                     exact script must run — declare `capabilities.shell.interpreter_runtime` (or \
                     `staged_runtime`) for the interpreter named above, listing the directories \
                     its import machinery actually reads: measure them on this host with `strace \
                     -f -e trace=openat,getdents64 <the command>` rather than guessing, since \
                     murmur deliberately does not try to derive an interpreted program's import \
                     closure. Those directories are host-specific — \
                     `/opt/venv/lib/python3.11/site-packages` on one image, a distro \
                     `dist-packages` on the next — so declaring them ties the capsule to one \
                     image's layout. See {}",
                    murmur_artifact::diagnostic_link("E-CAP-006")
                ),
            ),
            // Distinct from both E-CAP-003 and E-CAP-004, and none of the three remedies help with
            // another: this one is not about the containment ladder at all. A network namespace is
            // what makes `capabilities.network.allow` mean anything for a subprocess, and every
            // Linux capsule that can spawn one needs it at every containment class — so neither
            // raising nor lowering a declared floor changes this answer. The hint therefore names
            // the host mechanism, never the manifest.
            error @ RuntimeError::EgressNamespaceUnavailable { .. } => CliError::with_hint(
                E_CAP_005,
                error.to_string(),
                format!(
                    "the refusal above names the exact remediation for this host. Run `mur doctor` \
                     to see what this machine can back — see {}",
                    murmur_artifact::diagnostic_link("E-CAP-005")
                ),
            ),
            // Delegate to the RuntimeError Display text so the versioned interface
            // name and rebuild hint can't drift from capsule-runtime's errors.rs.
            error @ RuntimeError::CapsuleExportMissing => {
                CliError::new(E_RUN_001, error.to_string())
            }
            error @ RuntimeError::ToolExportMissing { .. } => {
                CliError::new(E_RUN_001, error.to_string())
            }
            RuntimeError::WasiInit { path, message } => CliError::new(
                E_IO_003,
                format!("failed to initialize WASI for {path}: {message}"),
            ),
            RuntimeError::DriverNotConfigured => CliError::with_hint(
                E_RUN_005,
                "inference driver is not configured; add inference.driver.artifact to murmur.yaml",
                "add an inference.driver.artifact field naming the driver artifact to use",
            ),
            RuntimeError::DriverNotInstalled(name) => CliError::with_hint(
                E_RUN_006,
                format!("inference driver '{name}' is not installed in the local tool registry"),
                "declare the driver artifact in murmur.yaml artifacts: and run `mur run` to install it",
            ),
            RuntimeError::ModelLimits(error) => model_limits_error(&error),
            RuntimeError::InferenceSettings(error) => inference_settings_error(&error),
            error @ RuntimeError::ProviderToolNeedsVision { .. } => CliError::with_hint(
                E_RUN_057,
                error.to_string(),
                format!(
                    "run that driver choice on a model that reads images, or remove the computer \
                     tool from artifacts: — see {}",
                    murmur_artifact::diagnostic_link("E-RUN-057")
                ),
            ),
            error @ RuntimeError::ProviderToolMalformed { .. } => CliError::with_hint(
                E_RUN_058,
                error.to_string(),
                format!(
                    "provider_tool: holds kind: computer with display_width and display_height, \
                     each an integer from 1 to 65535; install a version of the artifact that \
                     ships a valid block, or remove it from artifacts: — see {}",
                    murmur_artifact::diagnostic_link("E-RUN-058")
                ),
            ),
            error @ RuntimeError::ProgramNeedsMalformed { .. } => CliError::with_hint(
                E_RUN_062,
                error.to_string(),
                format!(
                    "a programs: need names a library by soname, a file beside a declared \
                     library, a program_folder, a system location or an etc name, never a host \
                     path; install a version of the artifact that ships a valid block, or remove \
                     it from artifacts: — see {}",
                    murmur_artifact::diagnostic_link("E-RUN-062")
                ),
            ),
            error @ RuntimeError::CapsuleBlockNoticeRequired { .. } => CliError::with_hint(
                E_RUN_067,
                error.to_string(),
                format!(
                    "take the notice out of context.capsule_block.omit, or remove the inputs \
                     named so no untrusted content can reach the model — see {}",
                    murmur_artifact::diagnostic_link("E-RUN-067")
                ),
            ),
            error @ RuntimeError::GatewayArtifactDeclaresNoUpstreamAuth { .. } => {
                CliError::with_hint(
                    E_RUN_025,
                    error.to_string(),
                    "the runtime presents the key itself and needs the artifact to say how; \
                     update the artifact to a version whose murmur.yaml declares upstream_auth:, \
                     or remove gateway: from its entry",
                )
            }
            error @ RuntimeError::ProcessDriverInterfaceMissing { .. } => {
                // It exports no version of the process interface, so it is not a process driver;
                // no release built against another level would fix that.
                CliError::with_hint(
                    E_RUN_029,
                    error.to_string(),
                    format!(
                        "rebuild the driver against {PROCESS_DRIVER_IFACE}, or name a process \
                         driver"
                    ),
                )
            }
            RuntimeError::DriverStreamInterfaceNotServed {
                ref name,
                ref expected,
                ..
            } => {
                // The import names an interface the served stream package does not define.
                let hint = format!(
                    "rebuild {name} against {expected}, the stream interface this mur serves; \
                     pin a release built against it in murmur.yaml and run `mur install`"
                );
                CliError::with_hint(E_RUN_029, error.to_string(), hint)
            }
            RuntimeError::WitLevelMismatch {
                ref name,
                level,
                ..
            } => CliError::with_hint(
                E_WIT_LEVEL_001,
                error.to_string(),
                crate::wit_level::search_hint(name, level),
            ),
            error @ RuntimeError::NeedsLaterMur { .. } => {
                CliError::with_hint(E_REG_020, error.to_string(), NEEDS_LATER_MUR_HINT)
            }
            error @ RuntimeError::HttpDriverExportsProcessInterface { .. } => CliError::with_hint(
                E_RUN_030,
                error.to_string(),
                "set inference.transport: process to use this driver, or name an http driver",
            ),
            error @ RuntimeError::ProcessDriverReportsNoUsage { .. } => CliError::with_hint(
                E_RUN_038,
                error.to_string(),
                "use a driver release that reports its harness's token usage, or remove the \
                 ceiling — a ceiling murmur can never measure against would let the run go on \
                 for ever",
            ),
            error @ RuntimeError::ProcessDriverRequiredEnvNotAllowed { .. } => CliError::with_hint(
                E_CAP_019,
                error.to_string(),
                "add each variable to capabilities.env.allow — the harness sees only variables \
                 the manifest declares",
            ),
            error @ RuntimeError::HarnessNeedsNotAllowed { .. } => CliError::with_hint(
                E_CAP_021,
                error.to_string(),
                "grant each path under capabilities.harness.paths (on this transport: process \
                 capsule) and each host under capabilities.network.allow — the harness reaches \
                 only what the manifest also allows, never more than the class gives every command",
            ),
            error @ RuntimeError::HarnessPathsRequireProcessTransport => CliError::with_hint(
                E_CAP_021,
                error.to_string(),
                "remove capabilities.harness, or set inference.transport: process — the block \
                 reaches the process harness and nothing else",
            ),
            error @ RuntimeError::HarnessBinaryNotFound { .. } => CliError::with_hint(
                E_RUN_006,
                error.to_string(),
                "install the harness this capsule's process driver drives, or point \
                 inference.command at the executable to run",
            ),
            error @ RuntimeError::HarnessTurnFailed { .. } => CliError::with_hint(
                E_RUN_033,
                error.to_string(),
                "see `mur trace show` for the turn; auth means the harness is not signed in on \
                 this host, quota means wait or raise the plan's limit, and max-turns means \
                 raise inference.max_turns",
            ),
            error @ RuntimeError::HarnessSessionGone { .. } => CliError::with_hint(
                E_RUN_036,
                error.to_string(),
                concat!(
                    "the harness no longer holds that conversation. murmur left the id where it \
                     is, so the next task in this context fails the same way rather than answering \
                     from nothing. Ask for it to be dropped and this context starts a new \
                     conversation: `mur run --context <id> --forget-session`, or \
                     `\"forgetSession\": true` under the murmur door extension's key in the next \
                     SendMessage or SendStreamingMessage message's metadata — see ",
                    murmur_artifact::docs_reference_url!("agent-card/#forget-session")
                ),
            ),
            error @ RuntimeError::ForgetSessionUnsupportedTransport { .. } => CliError::with_hint(
                E_RUN_039,
                error.to_string(),
                concat!(
                    "a harness owns the conversation only under inference.transport: process, so \
                     that is the only transport with a session to forget; every other one keeps \
                     its conversation record here, which `mur conversation rm` removes — see ",
                    murmur_artifact::docs_reference_url!("cli/")
                ),
            ),
            error @ RuntimeError::ProcessDriverCallFailed { .. } => CliError::with_hint(
                E_RUN_034,
                error.to_string(),
                "the driver refused or failed to translate for its harness; check \
                 inference.driver.config, or use a driver release built for this harness version",
            ),
            error @ RuntimeError::ProcessHarnessInactive { .. } => CliError::with_hint(
                E_RUN_035,
                error.to_string(),
                "the harness was waiting on something that never came; check `mur trace show` \
                 for the last thing it did",
            ),
            error @ RuntimeError::ProcessDriverLoad { .. } => CliError::with_hint(
                E_RUN_032,
                error.to_string(),
                format!("the driver must export {PROCESS_DRIVER_IFACE} and import nothing but WASI"),
            ),
            error @ RuntimeError::DispatchNeedsQueueAndSleep { .. } => CliError::with_hint(
                E_RUN_074,
                error.to_string(),
                format!(
                    "set lifecycle.task_acceptance: queue and lifecycle.after_task: sleep in \
                     murmur.yaml and launch without a --lifecycle-* flag that changes them, or \
                     remove capabilities.spawn.dispatch — see {}",
                    murmur_artifact::diagnostic_link(E_RUN_074)
                ),
            ),
            error @ RuntimeError::FormationMemberRunsTasksAtOnce { .. } => CliError::with_hint(
                E_RUN_075,
                error.to_string(),
                format!(
                    "remove lifecycle.max_running from the member's murmur.yaml, or set it to 1 \
                     — see {}",
                    murmur_artifact::diagnostic_link(E_RUN_075)
                ),
            ),
            error @ RuntimeError::QueueWithoutRoom => CliError::with_hint(
                E_MAN_003,
                error.to_string(),
                "set lifecycle.queue_depth to 1 or more in murmur.yaml, or launch without \
                 --lifecycle-task-acceptance queue",
            ),
            error @ RuntimeError::GatewayWithoutCredential { .. } => CliError::with_hint(
                E_CAP_018,
                error.to_string(),
                GATEWAY_WITHOUT_CREDENTIAL_HINT,
            ),
            ref error @ RuntimeError::GatewayCredentialNotFound { ref variable, .. } => {
                CliError::with_hint(
                    E_MAN_003,
                    error.to_string(),
                    format!(
                        "store the key with `mur config set -g credentials.{variable} <key>`, \
                         which running capsules re-read, or export {variable} before launching"
                    ),
                )
            }
            error @ RuntimeError::SpendLedgerUnavailable { .. } => CliError::with_hint(
                E_RUN_026,
                error.to_string(),
                "spend.machine_tokens_per_day is set in config.yaml, and the machine spend ceiling \
                 cannot be kept without its ledger; make ~/.murmur/spend a directory this user can \
                 write, or remove spend.machine_tokens_per_day",
            ),
            error @ RuntimeError::ControlTokenUnwritable { .. } => CliError::with_hint(
                E_RUN_041,
                error.to_string(),
                "make ~/.murmur/running a directory this user can write, or remove control: from \
                 murmur.yaml — a capsule whose declared controllability no controller could reach \
                 does not run",
            ),
            RuntimeError::AgentLoopFailed(message) => CliError::new(
                E_RUN_007,
                format!("agent loop failed: {message}"),
            ),
            error @ RuntimeError::HostCallPanicked { .. } => {
                CliError::new(E_RUN_007, format!("agent loop failed: {error}"))
            }
            error @ RuntimeError::TaskDidNotComplete {
                exit_status: "canceled",
                ..
            } => CliError::with_hint(
                E_RUN_040,
                error.to_string(),
                "the task was canceled before it completed, so out/result.txt in the session's \
                 records directory holds no result; `mur trace show <session>` shows the turn it \
                 was canceled on and why",
            ),
            error @ RuntimeError::TaskDidNotComplete { .. } => CliError::with_hint(
                E_RUN_040,
                error.to_string(),
                "the task's result text is in out/result.txt in the session's records directory, \
                 and `mur trace show <session>` shows the turn it ended on and why",
            ),
            error @ RuntimeError::SpawnRegistrationFailed { .. } => CliError::with_hint(
                E_RUN_019,
                error.to_string(),
                "start the daemon the capsule registers with — `mur-roost --port 7700 \
                 --registry-path <store>` — and set MURMUR_ROOST_URL to its base URL, or drop \
                 capabilities.spawn.allow from the manifest if this capsule spawns nothing",
            ),
            RuntimeError::NativeTool { artifact, field } => native_tool_launch_error(&artifact, &field),
            error @ RuntimeError::InvalidCodeModePackage { .. } => {
                CliError::new(E_MAN_004, error.to_string())
            }
            error @ RuntimeError::CodeModeWithoutGuestWorkers => {
                CliError::new(E_IO_003, error.to_string())
            }
            error @ RuntimeError::BusImportRefused { .. } => {
                CliError::with_hint(E_CAP_022, error.to_string(), E_CAP_022_HINT)
            }
            RuntimeError::GuestWorkerLost(message) => CliError::with_hint(
                E_RUN_065,
                message,
                format!(
                    "a guest worker runs this session's WASM guests; one that dies takes its task \
                     with it, and the run's records end with the failure ({})",
                    murmur_artifact::diagnostic_link(E_RUN_065)
                ),
            ),
            RuntimeError::GuestWorkerStart(message) => CliError::with_hint(
                E_RUN_066,
                message,
                format!(
                    "the reason in the message is what went wrong. A worker that names variables in \
                     its environment was given them by something that ran before mur's own code, \
                     such as a library the binary links; report it with those names. mur starts \
                     its guest workers by re-running its own binary, so a binary replaced by \
                     another version mid-launch is another cause ({})",
                    murmur_artifact::diagnostic_link(E_RUN_066)
                ),
            ),
            error @ RuntimeError::SpawnerHandleUnreadable { .. } => CliError::with_hint(
                E_RUN_020,
                error.to_string(),
                "MURMUR_SPAWNER is injected by a parent capsule's runtime at launch; unset it to \
                 run this capsule directly",
            ),
            error @ RuntimeError::SpawnerLifelineUnreadable { .. } => CliError::with_hint(
                E_RUN_020,
                error.to_string(),
                "MURMUR_SPAWNER_LIFELINE is set by a parent capsule's runtime for each child it \
                 launches, beside MURMUR_SPAWNER, and is not for operators; unset it to run this \
                 capsule directly",
            ),
            error @ RuntimeError::LauncherUnwatchable { .. } => CliError::with_hint(
                E_RUN_073,
                error.to_string(),
                format!(
                    "pass the pid of a running process, normally the app that launches mur run, or \
                     drop --parent-pid ({})",
                    murmur_artifact::diagnostic_link(E_RUN_073)
                ),
            ),
            error @ RuntimeError::SessionDeadlineUnenforceable { .. } => CliError::with_hint(
                E_RUN_053,
                error.to_string(),
                "only `mur run` enforces a deadline, for an agent capsule; drop --deadline",
            ),
            error @ RuntimeError::FormationIdUnreadable { .. } => CliError::with_hint(
                E_RUN_044,
                error.to_string(),
                "MURMUR_FORMATION_ID is set by the runtime that launches a formation's members and \
                 by a member's runtime for the children it spawns; unset it to run this capsule on \
                 its own",
            ),
            error @ RuntimeError::FormationPeersUnreadable { .. } => CliError::with_hint(
                E_RUN_046,
                error.to_string(),
                "MURMUR_FORMATION_PEERS is set by a formation member's runtime inside its own WASM \
                 components, never in a process environment; unset it to run this capsule",
            ),
            error @ RuntimeError::FormationChannelUnreadable { .. } => CliError::with_hint(
                E_RUN_046,
                error.to_string(),
                "MURMUR_FORMATION_CHANNEL is set by `mur run --roster` alone, for each member it \
                 starts, beside MURMUR_FORMATION_ID; launch the formation with `mur run --roster`, \
                 or unset both to run this capsule on its own",
            ),
            error @ RuntimeError::FormationLifelineUnreadable { .. } => CliError::with_hint(
                E_RUN_046,
                error.to_string(),
                "MURMUR_FORMATION_LIFELINE is set by `mur run --roster` for each member it \
                 launches, beside MURMUR_FORMATION_ID, and is not for operators; unset it to run \
                 this capsule on its own",
            ),
            RuntimeError::PortInUse { port } => CliError::with_hint(
                E_RUN_010,
                format!("port {port} is already bound"),
                "choose another port with --port or network.internal_port, or omit both to use \
                 an OS-assigned port",
            ),
            RuntimeError::Runtime(message) => {
                if message.contains("matching implementation was not found in the linker") {
                    linker_error_from_message(&message)
                } else {
                    CliError::new(
                        E_IO_003,
                        format!("runtime failure (debug): {:?}", RuntimeError::Runtime(message)),
                    )
                }
            }
        }
    }
}

impl From<RegistryError> for CliError {
    fn from(error: RegistryError) -> Self {
        match error {
            RegistryError::NotFound { name, version } => CliError::new(
                E_REG_001,
                format!("artifact {name}@{version} is not in the store"),
            ),
            RegistryError::Conflict { name, version } => CliError::with_hint(
                E_REG_003,
                format!("artifact {name}@{version} already exists in the store"),
                "use a new version string or remove the existing artifact",
            ),
            RegistryError::ReservedVersion(version) => CliError::with_hint(
                E_REG_004,
                format!("version '{version}' is reserved and cannot be published"),
                "reserved strings: latest, stable, edge — use an explicit semver version",
            ),
            RegistryError::InvalidInput(message) => {
                CliError::new(E_IO_003, format!("registry error: {message}"))
            }
            error @ RegistryError::InvalidBuildInfo { .. } => CliError::with_hint(
                E_IO_003,
                error.to_string(),
                "murmur-build.json is written by `mur build`, never by hand; rebuild the artifact \
                 with `mur build`, or ask its publisher to",
            ),
            RegistryError::PackedNameMismatch {
                name,
                version,
                packed,
            } => {
                let scope = murmur_artifact::ArtifactName::parse(&name)
                    .map(|name| name.scope().to_string())
                    .unwrap_or_else(|_| "<scope>".to_string());
                let hint = format!(
                    "an artifact is filed under the name its own murmur.yaml declares; install it \
                     as {scope}/{packed}"
                );
                let message = RegistryError::PackedNameMismatch {
                    name,
                    version,
                    packed,
                }
                .to_string();
                CliError::with_hint(E_REG_002, message, hint)
            }
            error @ RegistryError::MalformedModelsTable { .. } => CliError::with_hint(
                E_REG_011,
                error.to_string(),
                "the driver's own murmur.yaml is at fault; use a release of the driver whose \
                 models: table and tool_call_limit_secs are well formed — mur build refuses the \
                 same declaration with E-BLD-005",
            ),
            error @ RegistryError::NativeTool { .. } => {
                CliError::with_hint(E_REG_012, error.to_string(), NATIVE_TOOL_INSTALL_HINT)
            }
            error @ RegistryError::SkillLayout { .. } => {
                CliError::with_hint(E_REG_017, error.to_string(), SKILL_LAYOUT_HINT)
            }
            error @ RegistryError::UnsafePresetEntry { .. } => {
                CliError::with_hint(E_REG_021, error.to_string(), UNSAFE_PRESET_ENTRY_HINT)
            }
            RegistryError::IntegrityMismatch { name, version, .. } => CliError::with_hint(
                E_REG_002,
                format!("artifact integrity check failed for {name}@{version}"),
                "artifact on disk does not match murmur.lock — re-publish or delete the lock",
            ),
            RegistryError::HomeDirNotFound => {
                CliError::new(E_IO_001, "could not determine home directory")
            }
            RegistryError::Io { source, .. } => {
                CliError::new(E_IO_003, format!("registry I/O error: {source}"))
            }
        }
    }
}

impl From<ManifestError> for CliError {
    fn from(error: ManifestError) -> Self {
        match error {
            ManifestError::MissingField { field } => CliError::new(
                E_MAN_001,
                format!("{MANIFEST_FILENAME}: missing required field '{field}'"),
            ),
            ManifestError::YamlSyntax(message) => CliError::new(E_MAN_002, message),
            ManifestError::InvalidType {
                field,
                expected,
                got,
            } => CliError::new(
                E_MAN_003,
                format!(
                    "{MANIFEST_FILENAME}: field '{field}' has invalid type (expected {expected}, got {got})"
                ),
            ),
            ManifestError::InvalidValue { field, message } => CliError::new(
                E_MAN_003,
                format!("{MANIFEST_FILENAME}: field '{field}' {message}"),
            ),
            error @ ManifestError::RegistryBlock => {
                CliError::with_hint(E_MAN_003, error.to_string(), REGISTRY_BLOCK_HINT)
            }
            error @ ManifestError::NativeTool { .. } => {
                CliError::with_hint(E_BLD_007, error.to_string(), NATIVE_TOOL_BUILD_HINT)
            }
            ManifestError::NotFound(path) => {
                CliError::new(E_IO_001, format!("{MANIFEST_FILENAME} not found at {path}"))
            }
            ManifestError::Io { path, source } => CliError::new(
                E_IO_003,
                format!("failed to read {MANIFEST_FILENAME} at {path}: {source}"),
            ),
        }
    }
}

impl From<BuildError> for CliError {
    fn from(error: BuildError) -> Self {
        match error {
            BuildError::Manifest(error) => CliError::from(error),
            BuildError::InvalidOutputExtension(path) => CliError::new(
                E_IO_003,
                format!("output path must end with .mur.zip: {path}"),
            ),
            BuildError::CreateOutput { path, source } => {
                io_error_with_path("failed to create output file", &path, source)
            }
            BuildError::ReadSource { path, source } => {
                io_error_with_path("failed to read source", &path, source)
            }
            BuildError::WorkingDir(source) => CliError::new(
                E_IO_003,
                format!("failed to determine working directory: {source}"),
            ),
            BuildError::PackageFile { path, source } => {
                io_error_with_path("failed to package file", &path, source)
            }
            BuildError::Zip { path, source } => CliError::new(
                E_IO_003,
                format!("zip error while writing {path}: {source}"),
            ),
            error @ BuildError::SkillManifest { .. } => {
                CliError::with_hint(E_BLD_009, error.to_string(), SKILL_MANIFEST_HINT)
            }
            error @ BuildError::PresetManifest { .. } => {
                CliError::with_hint(E_BLD_013, error.to_string(), PRESET_MANIFEST_HINT)
            }
            BuildError::MissingRequiredFile { file, path } => CliError::new(
                E_IO_003,
                format!("missing required file '{file}' in {path}"),
            ),
            BuildError::InvalidArtifactName { name, reason } => CliError::with_hint(
                E_BLD_001,
                format!("invalid artifact name '{name}': {reason}"),
                "artifact names are lowercase letters, digits and inner hyphens, e.g. my-tool",
            ),
            BuildError::ScopedArtifactName { name } => {
                let hint = scoped_build_name_hint(murmur_artifact::tool_name_of(&name));
                CliError::with_hint(
                    E_BLD_001,
                    BuildError::ScopedArtifactName { name }.to_string(),
                    hint,
                )
            }
            BuildError::UnsafeRequiredPath { entry, reason } => CliError::with_hint(
                E_BLD_002,
                format!("requires_files entry '{entry}' has an unsafe path: {reason}"),
                "declare files by a relative path inside the source directory",
            ),
            BuildError::SymlinkedRequiredFile { entry, path } => CliError::with_hint(
                E_BLD_002,
                format!(
                    "requires_files entry '{entry}' is a symlink ({path}); declare the file it points to instead"
                ),
                "copy the target into the source directory, or declare its real path",
            ),
            error @ BuildError::ReservedBuildInfoEntry { .. } => CliError::with_hint(
                E_BLD_002,
                error.to_string(),
                "remove it from requires_files: — mur build writes murmur-build.json itself",
            ),
            BuildError::DuplicateArchiveEntry {
                first,
                second,
                entry,
            } => CliError::with_hint(
                E_BLD_002,
                format!(
                    "requires_files entries '{first}' and '{second}' both pack as the archive entry '{entry}'"
                ),
                "give each packaged file a distinct path inside the artifact",
            ),
            BuildError::PayloadShape(error) => CliError::with_hint(
                E_BLD_003,
                error.to_string(),
                "declare exactly one root *.wasm in requires_files: (or name it capsule.wasm)",
            ),
            error @ BuildError::RetiredAuthBlock(_) => CliError::with_hint(
                E_BLD_004,
                error.to_string(),
                format!(
                    "rename the block to upstream_auth: — an artifact published with \
                     {RETIRED_AUTH_BLOCK}: is refused at launch with E-RUN-025"
                ),
            ),
            error @ BuildError::ModelLimits(_) => CliError::with_hint(
                E_BLD_005,
                error.to_string(),
                "models: is a driver's table of model id to max_output_tokens and \
                 context_window, and optionally max_input_tokens (at most context_window), each \
                 an integer from 1 to 4294967295, and vision, a boolean; \
                 serves_only_listed_models is a boolean, true only on a driver whose models: \
                 table lists a model; tool_call_limit_secs is a whole number of seconds from 20 \
                 to 86400, only on a driver; a driver shipped with any of them malformed is \
                 refused at launch with E-RUN-052",
            ),
            error @ BuildError::ProviderTool(_) => CliError::with_hint(
                E_BLD_006,
                error.to_string(),
                "provider_tool: goes on a runtime: tool artifact and holds kind: computer with \
                 display_width and display_height, each an integer from 1 to 65535; a tool \
                 shipped with a malformed block is refused at launch with E-RUN-058",
            ),
            error @ BuildError::ProgramNeeds(_) => CliError::with_hint(
                E_BLD_008,
                error.to_string(),
                "programs: goes on a runtime: tool artifact; each need names what the program \
                 needs, never where: library (a soname), file with beside (a file name beside a \
                 declared library), program_folder (relative to the program's folder), system \
                 (fonts or ca_bundle) or etc (a name under /etc); a download: entry pins, per \
                 platform, an https url, its sha256 and optionally the file to run inside the zip \
                 — see https://docs.murmur.nexus/reference/manifest/#artifact-programs",
            ),
            error @ BuildError::Auth(_) => CliError::with_hint(
                E_BLD_010,
                error.to_string(),
                "auth: holds requirement (required, optional or none) and, unless it is none, \
                 methods: each with kind (api_key, oauth2 or env_token), credential (the \
                 upper-case name of the variable holding it, required on api_key and oauth2), \
                 an optional https endpoint, scopes, expires and supplied_by on oauth2 only, \
                 https authorize_url and token_url (required) and authorize_params on an oauth2 \
                 method with supplied_by: gateway only, and a note of at most 200 characters; \
                 the runtime never reads the block — see \
                 https://docs.murmur.nexus/reference/manifest/#artifact-auth",
            ),
            error @ BuildError::AuthWithoutUpstreamAuth(_) => CliError::with_hint(
                E_BLD_011,
                error.to_string(),
                "add an upstream_auth: block naming the header and a value template holding \
                 {key}, or, if the artifact reads the token from its own environment, declare \
                 the method as kind: env_token — see \
                 https://docs.murmur.nexus/reference/manifest/#upstream-auth",
            ),
            error @ BuildError::RosterMember { .. } => CliError::with_hint(
                E_BLD_012,
                error.to_string(),
                murmur_artifact::roster_package::ROSTER_MEMBER_HINT,
            ),
            error @ BuildError::RosterSummary(_) => CliError::with_hint(
                E_BLD_012,
                error.to_string(),
                murmur_artifact::roster_package::ROSTER_MEMBER_HINT,
            ),
            BuildError::Roster(error) => {
                let hint = match &error {
                    murmur_artifact::RosterError::Malformed { hint, .. } => hint.clone(),
                    _ => None,
                };
                CliError::from(RosterRefusal::Malformed {
                    message: error.to_string(),
                    hint,
                })
            }
        }
    }
}

/// The hint of every `E-REG-020`.
pub(crate) const NEEDS_LATER_MUR_HINT: &str = "upgrade mur to the release the artifact requires \
     or a later one, or use a version of the artifact that requires this mur or an earlier one";

/// `E-REG-020`: `name@version` declares `requires.mur` `required`, later than this mur, `running`.
pub(crate) fn needs_later_mur(
    name: &str,
    version: &str,
    required: &semver::Version,
    running: &semver::Version,
) -> CliError {
    CliError::from(RuntimeError::NeedsLaterMur {
        name: name.to_string(),
        version: version.to_string(),
        required: required.to_string(),
        running: running.to_string(),
    })
}

/// `E-REG-019`: the roster archive `name@version`'s packed summary does not match its files.
pub(crate) fn roster_summary_refusal(
    name: &str,
    version: &str,
    error: &murmur_artifact::RosterSummaryError,
) -> CliError {
    CliError::with_hint(
        E_REG_019,
        format!("roster '{name}@{version}': {error}"),
        "rebuild the roster with `mur build` from its folder and publish the new archive; an \
         archive whose summary does not describe its files is never stored",
    )
}

/// A full artifact name from the command line, or `E-REG-007` naming why it is not one: for a
/// bare name, with the hint naming its scoped forms.
pub(crate) fn artifact_name_arg(input: &str) -> Result<murmur_artifact::ArtifactName, CliError> {
    murmur_artifact::ArtifactName::parse(input).map_err(artifact_name_error)
}

/// `E-REG-007` for a command-line name that is not a full name.
pub(crate) fn artifact_name_error(error: murmur_artifact::ArtifactNameError) -> CliError {
    match error.hint() {
        Some(hint) => CliError::with_hint(E_REG_007, error.to_string(), hint),
        None => CliError::new(E_REG_007, error.to_string()),
    }
}

/// The refusal of a `local/` artifact the stores do not hold, at `version` or, for `None`, at
/// any version. No source serves the `local` scope, so none is asked.
pub(crate) fn local_store_miss(
    name: &murmur_artifact::ArtifactName,
    version: Option<&str>,
) -> CliError {
    let scope = murmur_artifact::LOCAL_SCOPE;
    let (message, file_version) = match version {
        Some(version) => (
            format!(
                "artifact {name}@{version} is not in the store, and no source serves the \
                 '{scope}' scope"
            ),
            version,
        ),
        None => (
            format!("no source serves the '{scope}' scope, so {name} cannot be looked up"),
            "<version>",
        ),
    };
    CliError::with_hint(
        E_REG_001,
        message,
        format!(
            "a {scope}/ artifact is installed from its .mur.zip file: mur install ./{}-{file_version}.mur.zip",
            name.name()
        ),
    )
}

/// The hint for a scoped `name:` (or `--skill` name) handed to `mur build`.
pub(crate) fn scoped_build_name_hint(bare: &str) -> String {
    format!(
        "the scope belongs to the source the artifact is published from, not to the artifact: \
         name it '{bare}', and it installs as <owner>/{bare} from github.com/<owner> or as \
         local/{bare} from its .mur.zip file"
    )
}

impl From<RosterRefusal> for CliError {
    fn from(refusal: RosterRefusal) -> Self {
        let message = refusal.to_string();
        let (code, hint) = match &refusal {
            RosterRefusal::Malformed {
                hint: Some(hint), ..
            } => (E_ROS_001, hint.clone()),
            RosterRefusal::Malformed { hint: None, .. } => (
                E_ROS_001,
                format!(
                    "correct the key named above in roster.yaml — see {} for every key, its type \
                     and whether it is required",
                    murmur_artifact::docs_reference_url!("roster/#fields")
                ),
            ),
            RosterRefusal::DuplicateMember { member } => (
                E_ROS_003,
                format!(
                    "give each member in roster.yaml its own name and rename one '{member}'; two \
                     members may run the same capsule under different names"
                ),
            ),
            RosterRefusal::EntryNotDesignated => (
                E_ROS_002,
                "mark the member that receives the formation's task with `entry: true` in \
                 roster.yaml"
                    .to_string(),
            ),
            RosterRefusal::EntryDesignatedMoreThanOnce { .. } => (
                E_ROS_002,
                "keep `entry: true` in roster.yaml on the one member that receives the \
                 formation's task, and remove it from the others"
                    .to_string(),
            ),
            RosterRefusal::UnknownMemberInRule { unknown, .. } => (
                E_ROS_004,
                format!(
                    "add '{unknown}' to roster.yaml's members, or correct the name in the \
                     reachability rule"
                ),
            ),
            RosterRefusal::RuleCallsEntryMember { from, entry } => (
                E_ROS_008,
                format!(
                    "remove '{entry}' from that rule's `to` in roster.yaml. For '{from}' to report \
                     to '{entry}', write the edge the other way — `- from: {entry}` with `to: \
                     [{from}]` — so '{entry}' hands '{from}' its work with call-member and \
                     '{from}''s answer comes back into '{entry}''s own task; '{from}' then needs \
                     exports.peer_tasks.accept: true in its murmur.yaml"
                ),
            ),
            RosterRefusal::MemberUnresolvable { coordinate, .. } => (
                E_ROS_007,
                format!(
                    "run `mur install` with no argument in the folder holding roster.yaml, which \
                     installs {coordinate} and every other member with what each pins into that \
                     folder's store, or change the member's version in roster.yaml to one `mur \
                     list` shows"
                ),
            ),
            RosterRefusal::SourceUnusable { source_path, .. } => (
                E_ROS_007,
                format!(
                    "`source: {source_path}` names a folder relative to the directory holding \
                     roster.yaml; it must hold the capsule's murmur.yaml and the murmur.lock that \
                     pins its artifacts, which `mur install` run in that folder writes"
                ),
            ),
            RosterRefusal::MemberLockConflict { .. } => (
                E_REG_005,
                "change the member's version in roster.yaml to the one murmur.lock pins; if this \
                 is an intentional upgrade, remove the stale entry from murmur.lock and run mur \
                 install"
                    .to_string(),
            ),
            RosterRefusal::CalleeDoesNotServePeers { member } => (
                E_ROS_005,
                format!(
                    "declare `exports.peer_tasks.accept: true` in the murmur.yaml of the capsule \
                     '{member}' runs and rebuild it, or remove '{member}' from every rule's `to` \
                     in roster.yaml"
                ),
            ),
            RosterRefusal::MemberNotAuthenticated { member } => (
                E_ROS_006,
                format!(
                    "declare `network.authentication` in the murmur.yaml of the capsule '{member}' \
                     runs and rebuild it, or remove the peer traffic from roster.yaml. A capsule \
                     that declares network.authentication cannot also declare \
                     capabilities.spawn.allow (E-MAN-003)"
                ),
            ),
            RosterRefusal::MemberInferenceRefused {
                member,
                key,
                origin,
                ..
            } => (
                E_ROS_009,
                match origin {
                    capsule_runtime::InferenceValueSource::Roster => format!(
                        "set `{key}` on member '{member}' in roster.yaml to a value its driver \
                         takes, or remove it to run the manifest's value; `mur doctor` shows what \
                         each member runs — see {}",
                        murmur_artifact::docs_reference_url!("roster/#member-inference")
                    ),
                    capsule_runtime::InferenceValueSource::Manifest
                        if !["model", "effort", "thinking"].contains(&key.as_str()) =>
                    {
                        format!(
                            "roster.yaml cannot set {key}; remove model, effort and thinking \
                             from member '{member}', or run a capsule whose manifest's {key} its \
                             driver takes — see {}",
                            murmur_artifact::docs_reference_url!("roster/#member-inference")
                        )
                    }
                    capsule_runtime::InferenceValueSource::Manifest => format!(
                        "the manifest's {key} does not run with what roster.yaml sets for member \
                         '{member}'; set `{key}` on the member in roster.yaml to a value its \
                         driver takes for that model, or choose another model — see {}",
                        murmur_artifact::docs_reference_url!("roster/#member-inference")
                    ),
                },
            ),
        };
        CliError::with_hint(code, message, hint)
    }
}

impl From<std::io::Error> for CliError {
    fn from(error: std::io::Error) -> Self {
        match error.kind() {
            std::io::ErrorKind::PermissionDenied => {
                CliError::new(E_IO_002, format!("permission denied: {error}"))
            }
            std::io::ErrorKind::NotFound => CliError::new(E_IO_001, format!("not found: {error}")),
            _ => CliError::new(E_IO_003, format!("I/O error: {error}")),
        }
    }
}

fn io_error_with_path(prefix: &str, path: &str, source: std::io::Error) -> CliError {
    match source.kind() {
        std::io::ErrorKind::NotFound => {
            CliError::new(E_IO_001, format!("{prefix} at {path}: {source}"))
        }
        std::io::ErrorKind::PermissionDenied => {
            CliError::new(E_IO_002, format!("{prefix} at {path}: {source}"))
        }
        _ => CliError::new(E_IO_003, format!("{prefix} at {path}: {source}")),
    }
}

fn linker_error_from_message(message: &str) -> CliError {
    let mut text = "capsule requires a WASI interface the runtime has not linked; check that the required capability is declared in murmur.yaml".to_string();
    if let Some(iface) = extract_interface_name(message) {
        text.push_str(&format!(" (missing interface: {iface})"));
    }
    CliError::new(E_RUN_002, text)
}

fn extract_interface_name(message: &str) -> Option<String> {
    let mut in_tick = false;
    let mut current = String::new();

    for ch in message.chars() {
        if ch == '`' {
            if in_tick {
                if current.contains(':') || current.contains('/') {
                    return Some(current);
                }
                current.clear();
                in_tick = false;
            } else {
                in_tick = true;
                current.clear();
            }
            continue;
        }

        if in_tick {
            current.push(ch);
        }
    }

    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `E-RUN-012` names this host's cause in its message and carries its fix as the hint, the
    /// fix's command lines on their own lines below it.
    #[test]
    fn e_run_012_carries_this_hosts_cause_and_fix() {
        let fix =
            "enable the controllers for the children of /sys/fs/cgroup, with no process left \
                   directly in it (see \
                   https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    \
                   echo \"+memory +pids +cpu +io\" > /sys/fs/cgroup/cgroup.subtree_control";
        let cli = CliError::from(RuntimeError::CgroupDelegationUnavailable {
            reason: "no delegated parent was adopted: parent does not enable memory,pids,cpu"
                .to_string(),
            cause: "the cgroup above mur's (/sys/fs/cgroup) is delegated to uid 0 but does not \
                    enable memory, pids, cpu for its children"
                .to_string(),
            fix: fix.to_string(),
        });
        assert_eq!(cli.code, E_RUN_012);
        assert_eq!(cli.hint.as_deref(), Some(fix));
        assert!(
            cli.message.contains(
                "(no delegated parent was adopted: parent does not enable memory,pids,cpu); this \
                 host: the cgroup above mur's (/sys/fs/cgroup) is delegated to uid 0 but does not \
                 enable memory, pids, cpu for its children; on Linux the runtime refuses"
            ),
            "{}",
            cli.message
        );
        assert!(!cli.message.contains("subtree_control"), "{}", cli.message);
        let rendered = cli.to_string();
        assert!(
            rendered.ends_with(
                "\n  hint: enable the controllers for the children of /sys/fs/cgroup, with no \
                 process left directly in it (see \
                 https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    \
                 echo \"+memory +pids +cpu +io\" > /sys/fs/cgroup/cgroup.subtree_control"
            ),
            "{rendered}"
        );
    }

    /// A refusal on a host that looked ready names the route that looked usable, and a system
    /// unit's multi-line fix renders as the hint's sentence and its indented commands.
    #[test]
    fn e_run_012_on_a_host_that_looked_ready_names_the_route_and_the_units_fix() {
        let cause = "a session bus reaches the systemd user manager (user@1000.service), which \
                     delegates memory, pids, cpu, so the step named above is what failed";
        let fix = "give launcher.service Delegate=yes, then restart it (see \
                   https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    \
                   sudo mkdir -p /etc/systemd/system/launcher.service.d\n    printf \
                   \"[Service]\\nDelegate=yes\\nLimitNOFILE=65536\\n\" | sudo tee \
                   /etc/systemd/system/launcher.service.d/delegate.conf\n    sudo systemctl \
                   daemon-reload && sudo systemctl restart launcher.service";
        let cli = CliError::from(RuntimeError::CgroupDelegationUnavailable {
            reason: "could not create /sys/fs/cgroup/x: Read-only file system (os error 30)"
                .to_string(),
            cause: cause.to_string(),
            fix: fix.to_string(),
        });
        assert_eq!(cli.code, E_RUN_012);
        assert_eq!(cli.hint.as_deref(), Some(fix));
        assert!(
            cli.message.contains(&format!("; this host: {cause}; ")),
            "{}",
            cli.message
        );
        let rendered = cli.to_string();
        assert!(
            rendered.ends_with(
                "\n  hint: give launcher.service Delegate=yes, then restart it (see \
                 https://docs.murmur.nexus/reference/resource-limits/#delegated-parent):\n    \
                 sudo mkdir -p /etc/systemd/system/launcher.service.d\n    printf \
                 \"[Service]\\nDelegate=yes\\nLimitNOFILE=65536\\n\" | sudo tee \
                 /etc/systemd/system/launcher.service.d/delegate.conf\n    sudo systemctl \
                 daemon-reload && sudo systemctl restart launcher.service"
            ),
            "{rendered}"
        );
    }

    #[test]
    fn e_cap_022_names_the_artifact_and_code_mode_repl() {
        let cli = CliError::from(RuntimeError::BusImportRefused {
            artifact: "local/bus-repl-copy".to_string(),
        });
        assert_eq!(cli.code, E_CAP_022);
        let rendered = cli.to_string();
        assert!(
            rendered.starts_with(
                "error[E-CAP-022]: artifact 'local/bus-repl-copy' imports murmur:bus but is not \
                 the artifact code_mode.repl names"
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains(&format!("hint: {E_CAP_022_HINT}")),
            "{rendered}"
        );
    }

    #[test]
    fn e_cap_023_names_each_entry_and_links_its_entry() {
        let cli = CliError::from(RuntimeError::ProviderToolNameRefused {
            manifest: "/p/murmur.yaml".to_string(),
            entries: vec![capsule_runtime::tool_names::RefusedToolName {
                index: 1,
                name: "ld.bfd".to_string(),
            }],
        });
        assert_eq!(cli.code, E_CAP_023);
        let rendered = cli.to_string();
        assert!(
            rendered.starts_with(
                "error[E-CAP-023]: /p/murmur.yaml: capabilities.shell.allow[1] 'ld.bfd' cannot be \
                 sent as a tool name under inference.transport: http"
            ),
            "{rendered}"
        );
        let hint = rendered
            .lines()
            .find(|line| line.contains("hint:"))
            .unwrap_or_else(|| panic!("no hint: {rendered}"));
        for part in [
            "remove these entries from capabilities.shell.allow",
            "code_mode.repl",
            "code_mode.tools_visible: false",
            "inference.transport: process",
            "murmur does not rename shell tools",
            "/reference/diagnostics/#e-cap-023",
        ] {
            assert!(hint.contains(part), "{part:?} missing from: {hint}");
        }
    }

    #[test]
    fn e_run_065_names_the_lost_worker_and_links_its_entry() {
        let message =
            "the tools guest worker (pid 4242) was lost while running tool 'stall-tool': \
                       it was killed by signal 9 (SIGKILL); the task failed and the session ended";
        let cli = CliError::from(RuntimeError::GuestWorkerLost(message.to_string()));
        assert_eq!(cli.code, E_RUN_065);
        assert_eq!(cli.message, message);
        let rendered = cli.to_string();
        assert!(rendered.starts_with("error[E-RUN-065]: the tools guest worker (pid 4242)"));
        assert!(
            rendered.contains(&murmur_artifact::diagnostic_link("E-RUN-065")),
            "{rendered}"
        );
    }

    #[test]
    fn e_io_003_names_the_session_lock() {
        let reason = "/home/u/.murmur/sessions/ses_x/.lock: Resource temporarily unavailable \
                      (os error 11) after 8 attempts";
        let cli = CliError::from(RuntimeError::RuntimeDirUnavailable {
            reason: reason.to_string(),
        });
        assert_eq!(cli.code, E_IO_003);
        let rendered = cli.to_string();
        assert!(
            rendered.starts_with(&format!(
                "error[E-IO-003]: failed to create the runtime directory: {reason}"
            )),
            "{rendered}"
        );
        assert!(rendered.contains("after 8 attempts"), "{rendered}");
    }

    #[test]
    fn e_run_066_names_the_kind_and_the_reason_and_links_its_entry() {
        let message = "the driver guest worker could not be started: it speaks guest-worker \
                       protocol 99 (mur 0.0.0), not 1";
        let cli = CliError::from(RuntimeError::GuestWorkerStart(message.to_string()));
        assert_eq!(cli.code, E_RUN_066);
        let rendered = cli.to_string();
        assert!(
            rendered.starts_with(&format!("error[E-RUN-066]: {message}")),
            "{rendered}"
        );
        assert!(
            rendered.contains(&murmur_artifact::diagnostic_link("E-RUN-066")),
            "{rendered}"
        );
    }

    #[test]
    fn capsule_block_notice_required_maps_to_e_run_067_with_its_hint() {
        let cli = CliError::from(RuntimeError::CapsuleBlockNoticeRequired {
            notices: "untrusted_content_notice".to_string(),
            reasons: "capabilities.network.allow is not empty".to_string(),
        });
        assert_eq!(cli.code, E_RUN_067);
        let rendered = cli.to_string();
        assert!(
            rendered.starts_with(
                "error[E-RUN-067]: context.capsule_block.omit names untrusted_content_notice, \
                 which this capsule still needs: capabilities.network.allow is not empty"
            ),
            "{rendered}"
        );
        assert!(
            rendered.contains("take the notice out of context.capsule_block.omit"),
            "{rendered}"
        );
        assert!(
            rendered.contains(&murmur_artifact::diagnostic_link("E-RUN-067")),
            "{rendered}"
        );
    }

    #[test]
    fn a_workdir_path_refusal_maps_to_e_run_050_naming_the_path_and_the_link() {
        let cli = CliError::from(RuntimeError::WorkdirPathRefused {
            refusal: capsule_runtime::WorkdirRefusal {
                path: ".murmur/ses_a/plans/plan-1.json".to_string(),
                refused_at: ".murmur/ses_a/plans".to_string(),
                operation: capsule_runtime::WorkdirOperation::Write,
                reason: capsule_runtime::RefusalReason::Symlink,
            },
        });
        assert_eq!(cli.code, E_RUN_050);
        assert_eq!(
            cli.message,
            "refused to write .murmur/ses_a/plans/plan-1.json: .murmur/ses_a/plans is a \
             symbolic link inside the workdir"
        );
        assert!(
            cli.hint
                .as_deref()
                .unwrap_or_default()
                .contains(".murmur/ses_a/plans"),
            "{:?}",
            cli.hint
        );
    }

    #[test]
    fn a_workdir_path_refusal_hint_names_the_place_it_was_met() {
        let refusal = |refused_at: String| {
            CliError::from(RuntimeError::WorkdirPathRefused {
                refusal: capsule_runtime::WorkdirRefusal {
                    path: format!("{refused_at}/trace.jsonl"),
                    refused_at,
                    operation: capsule_runtime::WorkdirOperation::Write,
                    reason: capsule_runtime::RefusalReason::Symlink,
                },
            })
        };

        let in_workdir = refusal(".murmur/ses_a".to_string());
        assert_eq!(in_workdir.code, E_RUN_050);
        assert_eq!(
            in_workdir.hint.as_deref(),
            Some(
                "the runtime never follows a link inside the workdir; replace .murmur/ses_a with \
                 a regular file or directory, or remove it, and run again"
            )
        );

        let records = capsule_runtime::records_dir_root()
            .expect("the test HOME holds ~/.murmur")
            .join("home/u/project/workdir/ses_a");
        let records = records.display().to_string();
        let in_records = refusal(records.clone());
        assert_eq!(in_records.code, E_RUN_050);
        assert_eq!(
            in_records.hint.as_deref(),
            Some(
                format!(
                    "{records} is in mur's records directory, where mur never follows a link; \
                     remove it, or replace it with the directory it stands in for, and run again"
                )
                .as_str()
            )
        );
    }

    #[test]
    fn runtime_origin_refusal_maps_to_e_run_043() {
        let cli = CliError::from(RuntimeError::RuntimeOriginNotDeclarable {
            name: "pulled-tool".to_string(),
            version: "1.2.3".to_string(),
            session: "ses_puller".to_string(),
            declared_as: "gateway:",
        });
        assert_eq!(cli.code, E_RUN_043);
        assert!(
            cli.message.contains("'pulled-tool@1.2.3'") && cli.message.contains("ses_puller"),
            "{}",
            cli.message
        );
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(hint.contains("mur install pulled-tool@1.2.3"), "{hint}");
        assert!(hint.contains("gateway:"), "{hint}");
    }

    #[test]
    fn unreadable_formation_peers_map_to_e_run_046() {
        let cli = CliError::from(RuntimeError::FormationPeersUnreadable {
            reason: "it is set in this process's environment".to_string(),
        });
        assert_eq!(cli.code, E_RUN_046);
        assert!(
            cli.message.contains("MURMUR_FORMATION_PEERS")
                && cli.message.contains("set in this process's environment"),
            "{}",
            cli.message
        );
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(hint.contains("unset it"), "{hint}");
    }

    #[test]
    fn an_unreadable_formation_channel_maps_to_e_run_046() {
        let cli = CliError::from(RuntimeError::FormationChannelUnreadable {
            reason: "descriptor 9 is not open".to_string(),
        });
        assert_eq!(cli.code, E_RUN_046);
        assert!(
            cli.message.contains("MURMUR_FORMATION_CHANNEL")
                && cli.message.contains("descriptor 9 is not open"),
            "{}",
            cli.message
        );
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(hint.contains("mur run --roster"), "{hint}");
    }

    #[test]
    fn an_unreadable_formation_lifeline_maps_to_e_run_046() {
        let cli = CliError::from(RuntimeError::FormationLifelineUnreadable {
            reason: "descriptor 9 is a character device, and a lifeline is a pipe's read end"
                .to_string(),
        });
        assert_eq!(cli.code, E_RUN_046);
        assert!(
            cli.message.contains("MURMUR_FORMATION_LIFELINE"),
            "{}",
            cli.message
        );
        assert!(cli.message.contains("descriptor 9"), "{}", cli.message);
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(hint.contains("not for operators"), "{hint}");
    }

    #[test]
    fn an_unreadable_spawner_lifeline_maps_to_e_run_020() {
        let cli = CliError::from(RuntimeError::SpawnerLifelineUnreadable {
            reason: "descriptor 9 is a regular file, and a lifeline is a pipe's read end"
                .to_string(),
        });
        assert_eq!(cli.code, E_RUN_020);
        assert!(
            cli.message.starts_with(
                "MURMUR_SPAWNER_LIFELINE does not carry this session's spawner lifeline: \
                 descriptor 9 is a regular file"
            ),
            "{}",
            cli.message
        );
        assert!(
            cli.message.ends_with(
                "a delegated child that cannot hear its spawner would keep running after the \
                 session that delegated to it has ended, so the launch is refused"
            ),
            "{}",
            cli.message
        );
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(hint.contains("beside MURMUR_SPAWNER"), "{hint}");
        assert!(hint.contains("not for operators"), "{hint}");
    }

    #[test]
    fn an_unreadable_formation_id_maps_to_e_run_044() {
        let error = capsule_runtime::FormationId::parse("frm_ABC").unwrap_err();
        let cli = CliError::from(error);
        assert_eq!(cli.code, E_RUN_044);
        assert!(
            cli.message.contains("MURMUR_FORMATION_ID"),
            "{}",
            cli.message
        );
        assert!(!cli.message.contains("frm_ABC"), "{}", cli.message);
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(hint.contains("unset it"), "{hint}");
    }

    fn computer_tool(tool: &str) -> capsule_runtime::provider_tool::ProviderToolUse {
        capsule_runtime::provider_tool::ProviderToolUse {
            tool: tool.to_string(),
            kind: murmur_artifact::ProviderToolKind::Computer,
        }
    }

    /// A declared-`sealed` `E-CAP-003` names each provider tool on a `required by:` line under
    /// its message, and without one renders with no such line.
    #[test]
    fn provider_tool_required_by_line_on_the_sealed_floor_refusal() {
        use capsule_runtime::containment::ShortfallCause;
        use murmur_artifact::ContainmentClass;
        let render = |required_by| {
            CliError::from(RuntimeError::ContainmentFloorUnmet {
                declared: ContainmentClass::Sealed,
                achieved: ContainmentClass::Scoped,
                reason: "no mount namespace".to_string(),
                cause: ShortfallCause::Host,
                required_by,
            })
            .to_string()
        };
        let plain = "error[E-CAP-003]: declared containment class 'sealed' is not achievable on \
                     this host (achieved: 'scoped'): no mount namespace\n  hint: lower the \
                     declared floor to 'scoped' (capabilities.containment in murmur.yaml, \
                     containment in .murmur/config.yaml, or --containment), or run on a host that \
                     provides 'sealed'";
        assert_eq!(render(Vec::new()), plain);
        assert_eq!(
            render(vec![computer_tool("computer"), computer_tool("screen")]),
            plain.replace(
                "no mount namespace\n",
                "no mount namespace\n  required by: tool 'computer' (provider_tool: computer)\n  \
                 required by: tool 'screen' (provider_tool: computer)\n"
            )
        );
    }

    /// `E-CAP-005` names each provider tool the same way, and without one renders with no
    /// such line.
    #[test]
    fn provider_tool_required_by_line_on_the_egress_namespace_refusal() {
        use capsule_runtime::network_namespace::EgressNamespaceBlocker;
        let render = |required_by| {
            CliError::from(RuntimeError::EgressNamespaceUnavailable {
                blocker: EgressNamespaceBlocker::KernelSupportMissing,
                reason: "unshare failed".to_string(),
                required_by,
            })
            .to_string()
        };
        let plain = format!(
            "error[E-CAP-005]: this host cannot give the capsule's subprocess tree its own network \
             namespace, so capabilities.network.allow cannot be enforced for it: unshare failed\n  \
             hint: the refusal above names the exact remediation for this host. Run `mur doctor` \
             to see what this machine can back — see {}",
            murmur_artifact::diagnostic_link("E-CAP-005")
        );
        assert_eq!(render(Vec::new()), plain);
        assert_eq!(
            render(vec![computer_tool("computer")]),
            plain.replace(
                "unshare failed\n",
                "unshare failed\n  required by: tool 'computer' (provider_tool: computer)\n"
            )
        );
    }

    #[test]
    fn provider_tool_refusals_render_under_their_codes() {
        use murmur_artifact::ContainmentClass;
        let sealed = CliError::from(RuntimeError::ProviderToolRequiresSealed {
            tools: vec![computer_tool("computer")],
            declared: ContainmentClass::Scoped,
            host_can_back: ContainmentClass::Sealed,
        });
        assert_eq!(sealed.code, E_CAP_003);
        assert_eq!(
            sealed.message,
            "tool 'computer' (provider_tool: computer) declares a provider tool, which runs only \
             under the 'sealed' containment floor, and the effective containment floor is \
             'scoped'"
        );
        let hint = sealed.hint.unwrap_or_default();
        assert!(
            hint.starts_with(
                "set `capabilities.containment: sealed` in murmur.yaml (or pass `--containment \
                 sealed`); this host can back 'sealed'"
            ),
            "{hint}"
        );
        let weaker_host = CliError::from(RuntimeError::ProviderToolRequiresSealed {
            tools: vec![computer_tool("a"), computer_tool("b")],
            declared: ContainmentClass::Advisory,
            host_can_back: ContainmentClass::Scoped,
        });
        assert!(weaker_host
            .message
            .starts_with("tool 'a' (provider_tool: computer), tool 'b' (provider_tool: computer) declare a provider tool"));
        assert!(weaker_host.hint.unwrap_or_default().contains(
            "this host can back 'scoped', so the capsule also needs a host that provides 'sealed'"
        ));
        let vision = CliError::from(RuntimeError::ProviderToolNeedsVision {
            tool: "computer".to_string(),
            kind: murmur_artifact::ProviderToolKind::Computer,
            model: "probe-model".to_string(),
            choice: "primary".to_string(),
            driver: "local/drv@0.1.0".to_string(),
        });
        assert_eq!(vision.code, E_RUN_057);
        assert!(!vision.message.contains('\n'), "{}", vision.message);
        let malformed = CliError::from(RuntimeError::ProviderToolMalformed {
            artifact: "local/computer@0.1.0".to_string(),
            reason: "murmur.yaml: field 'provider_tool.display_width' must be an integer from 1 \
                     to 65535"
                .to_string(),
        });
        assert_eq!(malformed.code, E_RUN_058);
        assert!(malformed.message.contains("local/computer@0.1.0"));
        let needs = CliError::from(RuntimeError::ProgramNeedsMalformed {
            artifact: "local/needs-tool@0.1.0".to_string(),
            reason: "murmur.yaml: field 'programs.cat.needs[0].library' is '/usr/lib/libx.so', an \
                     absolute host path"
                .to_string(),
        });
        assert_eq!(needs.code, E_RUN_062);
        assert!(
            needs.message.contains("local/needs-tool@0.1.0"),
            "{}",
            needs.message
        );
        assert!(
            needs.message.contains("an absolute host path"),
            "{}",
            needs.message
        );
    }

    /// `E-CAP-003`'s hint names the change that meets the floor for the cause that missed it: a
    /// different host only when the host is what fell short.
    #[test]
    fn a_containment_shortfall_hint_is_chosen_by_its_cause() {
        use capsule_runtime::containment::ShortfallCause;
        use murmur_artifact::ContainmentClass;
        let hint = |cause| {
            let cli = CliError::from(RuntimeError::ContainmentFloorUnmet {
                declared: ContainmentClass::Sealed,
                achieved: ContainmentClass::Advisory,
                reason: "a reason".to_string(),
                cause,
                required_by: Vec::new(),
            });
            assert_eq!(cli.code, E_CAP_003);
            cli.hint.unwrap_or_default()
        };
        let floor =
            "(capabilities.containment in murmur.yaml, containment in .murmur/config.yaml, \
                     or --containment)";
        assert_eq!(
            hint(ShortfallCause::InsideWorkdir),
            format!(
                "run with a --workdir that does not contain ~/.murmur, or lower the declared \
                 floor to 'advisory' {floor}"
            )
        );
        assert_eq!(
            hint(ShortfallCause::WorkdirExec),
            format!(
                "set capabilities.filesystem.workdir_exec to false, or lower the declared floor \
                 to 'advisory' {floor}"
            )
        );
        assert_eq!(
            hint(ShortfallCause::Host),
            format!(
                "lower the declared floor to 'advisory' {floor}, or run on a host that provides \
                 'sealed'"
            )
        );
    }

    #[test]
    fn runtime_origin_system_prompt_refusal_hint_names_the_inference_binding() {
        let cli = CliError::from(RuntimeError::RuntimeOriginNotDeclarable {
            name: "pulled-style".to_string(),
            version: "1.0.0".to_string(),
            session: "ses_puller".to_string(),
            declared_as: "inference.system_prompt_artifact",
        });
        assert_eq!(cli.code, E_RUN_043);
        assert_eq!(
            cli.hint.as_deref(),
            Some(
                "run `mur install pulled-style@1.0.0` to adopt the pin as operator-declared, or \
                 stop binding it as inference.system_prompt_artifact in murmur.yaml"
            )
        );
    }

    // Regression coverage for the versioned-only export errors (see
    // capsule-runtime/src/errors.rs): the CLI mapping must surface the versioned
    // interface name and the rebuild hint, not reconstruct stale unversioned text.
    #[test]
    fn capsule_export_missing_surfaces_versioned_name_and_rebuild_hint() {
        let cli = CliError::from(RuntimeError::CapsuleExportMissing);
        assert_eq!(cli.code, E_RUN_001);
        assert!(
            cli.message.contains("murmur:capsule/run@0.1.0"),
            "message should name the versioned interface: {}",
            cli.message
        );
        assert!(
            cli.message.contains("rebuild"),
            "message should carry the rebuild hint: {}",
            cli.message
        );
    }

    #[test]
    fn tool_export_missing_surfaces_versioned_name_and_rebuild_hint() {
        let cli = CliError::from(RuntimeError::ToolExportMissing {
            name: "echo-tool".to_string(),
        });
        assert_eq!(cli.code, E_RUN_001);
        assert!(
            cli.message.contains("'echo-tool'"),
            "message should name the artifact: {}",
            cli.message
        );
        assert!(
            cli.message.contains("murmur:tool/run@0.2.0"),
            "message should name the versioned interface: {}",
            cli.message
        );
        assert!(
            cli.message.contains("rebuild"),
            "message should carry the rebuild hint: {}",
            cli.message
        );
    }

    /// The last hop of the composed-root failure path: `capsule-runtime` returns this variant out
    /// of the agent turn loop (see `runtime::tests::a_sealed_composed_root_failure_ends_the_
    /// session_not_just_the_tool_call` for where it is produced), and it must land on its own
    /// code with its own remediation rather than on `E-CAP-003`'s "lower your declared floor",
    /// which would be the wrong instruction for a host that already cleared the probe.
    #[test]
    fn sealed_root_construction_failure_has_its_own_code_and_remediation() {
        let cli = CliError::from(RuntimeError::SealedRootConstructionFailed {
            detail: "sealed-root: bind (ro) /usr -> /tmp/usr failed: No such file or directory \
                     (os error 2)"
                .to_string(),
        });

        assert_eq!(cli.code, E_RUN_014);
        assert_ne!(
            cli.code, E_CAP_003,
            "a mid-session construction failure is not the pre-launch refusal"
        );
        assert!(
            cli.message.contains("composed root") && cli.message.contains("/usr"),
            "message should say what failed and carry the child's diagnostic: {}",
            cli.message
        );
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(
            hint.contains("--explain-scope"),
            "hint should point at the re-probe command: {hint}"
        );
    }

    /// `staged_runtime` without a `sealed` floor must not land on `E-CAP-003`. The two refusals
    /// read alike (both are pre-launch, both mention containment classes) and their remedies are
    /// exact opposites — `E-CAP-003` says lower the declared floor, this one says raise it — so an
    /// operator handed the wrong code would be told to make the problem worse.
    #[test]
    fn staged_runtime_without_sealed_has_its_own_code_and_opposite_remediation() {
        let cli = CliError::from(RuntimeError::StagedRuntimeRequiresSealed {
            binaries: vec!["python3".to_string()],
            declared: murmur_artifact::ContainmentClass::Scoped,
        });

        assert_eq!(cli.code, E_CAP_004);
        assert_ne!(
            cli.code, E_CAP_003,
            "an under-declared capsule is not a host that cannot deliver"
        );
        assert!(
            cli.message.contains("python3") && cli.message.contains("staged_runtime"),
            "message should name the grant and its binary: {}",
            cli.message
        );
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(
            hint.contains("sealed") && hint.contains("--explain-scope"),
            "hint should name the floor to set and how to inspect it: {hint}"
        );
    }

    /// The third member of the same family, and the one most easily confused with `E-CAP-004`:
    /// both are pre-launch refusals about a `sealed` capsule's runtime staging. `E-CAP-004` fires
    /// when a grant exists at too low a floor and says *raise the floor*; this one fires when the
    /// floor is already `sealed` and no grant exists at all, and says *add a grant*. An operator
    /// handed `E-CAP-004`'s advice here would go and change the one thing already correct, so the
    /// codes and the hints are asserted to be distinct.
    #[test]
    fn an_unreachable_interpreted_entrypoint_has_its_own_code_and_names_the_measurement() {
        let cli = CliError::from(RuntimeError::ShellBinaryPackageUnreachable {
            entries: vec![capsule_runtime::UnreachableEntrypoint {
                binary: "pip".to_string(),
                resolved_path: std::path::PathBuf::from("/home/dev/.local/bin/pip"),
                interpreter: "python3".to_string(),
            }],
        });

        assert_eq!(cli.code, E_CAP_006);
        assert_ne!(
            cli.code, E_CAP_004,
            "a missing grant at sealed is not a grant declared below sealed"
        );
        for expected in ["pip", "/home/dev/.local/bin/pip", "python3"] {
            assert!(
                cli.message.contains(expected),
                "message should name {expected}: {}",
                cli.message
            );
        }
        let hint = cli.hint.as_deref().unwrap_or_default();
        assert!(
            hint.contains("interpreter_runtime") && hint.contains("strace"),
            "hint should name the grant to declare and how to measure its directories: {hint}"
        );
        assert!(
            hint.contains("-m pytest"),
            "hint should also name the module-invocation remedy: {hint}"
        );
        assert!(
            hint.contains("no module entry point"),
            "hint should say which situation the interpreter_runtime remedy belongs to: {hint}"
        );
        assert!(
            hint.contains("host-specific") && hint.contains("one image's layout"),
            "hint should say the enumerated directories pin the capsule to one image: {hint}"
        );
    }

    /// The two remedies for `E-CAP-006` are not interchangeable and their order carries the
    /// advice. Invoking the module through an already-granted interpreter is portable — it needs
    /// no grant at all under a distro interpreter — while `interpreter_runtime` enumerates
    /// directories that differ between base images and so pins the capsule to one of them. An
    /// operator reads the rendered error top to bottom and acts on the first thing it offers, so
    /// the portable answer has to be the first thing it offers.
    #[test]
    fn the_unreachable_entrypoint_hint_offers_the_portable_remedy_before_the_pinning_one() {
        let rendered = CliError::from(RuntimeError::ShellBinaryPackageUnreachable {
            entries: vec![capsule_runtime::UnreachableEntrypoint {
                binary: "pytest".to_string(),
                resolved_path: std::path::PathBuf::from("/opt/venv/bin/pytest"),
                interpreter: "python3".to_string(),
            }],
        })
        .to_string();

        // Ordering is measured from the `hint:` marker on, not from the top of the rendered
        // text: the refusal's own message names `capabilities.shell.interpreter_runtime` while
        // stating the condition, and that message is fixed. The hint is the surface that offers
        // remedies, and it is the one whose order is being asserted.
        let hint = rendered
            .split_once("\n  hint: ")
            .unwrap_or_else(|| panic!("rendered error should carry a hint line: {rendered}"))
            .1;
        let module_form = hint
            .find("python3 -m pytest")
            .unwrap_or_else(|| panic!("hint should reach the module form: {hint}"));
        let grant = hint
            .find("interpreter_runtime")
            .unwrap_or_else(|| panic!("hint should still name the grant: {hint}"));
        assert!(
            module_form < grant,
            "the portable remedy must be stated before the pinning one: {hint}"
        );
    }
}
