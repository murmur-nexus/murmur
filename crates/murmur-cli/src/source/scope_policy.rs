//! Which scopes a command may fetch from: `registry.scopes.allow`, read from up to three files.
//!
//! | Layer | File | Role |
//! |---|---|---|
//! | System | [`SYSTEM_CONFIG_PATH`] | A ceiling the host's administrator sets; it holds nothing else |
//! | Global | `~/.murmur/config.yaml` | The user's list. Absent, and with no system file, only [`MURMUR_SCOPE`] |
//! | Project | `<cwd>/.murmur/config.yaml` | Narrows the layers above, never widens them |
//!
//! A scope is allowed when every layer that sets the key allows it. `local/` is never fetched, so
//! it is never asked about.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Once;

use murmur_artifact::{artifact_name_format_error, LOCAL_SCOPE, MURMUR_SCOPE};
use serde::Deserialize;

use crate::config::{mur_config_path, project_mur_config_path, read_mur_config_file, ScopesConfig};
use crate::error::{CliError, E_CFG_003, E_IO_003, E_REG_018};

/// The administrator's file. Only `registry.scopes` may be set in it.
pub(crate) const SYSTEM_CONFIG_PATH: &str = "/etc/murmur/config.yaml";

/// The entry that allows every scope.
pub(crate) const ALLOW_ALL: &str = "*";

/// The key this module reads, as messages name it.
const KEY: &str = "registry.scopes.allow";

/// [`SYSTEM_CONFIG_PATH`]. Debug builds read `MURMUR_DEBUG_SYSTEM_CONFIG` instead when it is set,
/// so tests can stand a file in for it; release builds read nothing from the environment.
fn system_config_path() -> PathBuf {
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os("MURMUR_DEBUG_SYSTEM_CONFIG") {
        return PathBuf::from(path);
    }
    PathBuf::from(SYSTEM_CONFIG_PATH)
}

/// One file's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Allow {
    All,
    Only(BTreeSet<String>),
}

impl Allow {
    fn intersect(self, other: &Allow) -> Allow {
        match (self, other) {
            (Allow::All, other) => other.clone(),
            (allowed, Allow::All) => allowed,
            (Allow::Only(mine), Allow::Only(theirs)) => {
                Allow::Only(mine.intersection(theirs).cloned().collect())
            }
        }
    }

    fn allows(&self, scope: &str) -> bool {
        match self {
            Allow::All => true,
            Allow::Only(scopes) => scopes.contains(scope),
        }
    }

    /// The list as a message shows it.
    fn shown(&self) -> String {
        match self {
            Allow::All => "every scope".to_string(),
            Allow::Only(scopes) if scopes.is_empty() => "no scope".to_string(),
            Allow::Only(scopes) => format!(
                "only {}",
                scopes.iter().cloned().collect::<Vec<_>>().join(", ")
            ),
        }
    }
}

/// One file that sets the key.
#[derive(Debug, Clone)]
struct Layer {
    file: PathBuf,
    allow: Allow,
}

/// Which layer refuses a scope.
enum Refusal<'a> {
    System(&'a Layer),
    Global(&'a Layer),
    Default,
    Project(&'a Layer),
}

/// The effective `registry.scopes.allow` of one command.
#[derive(Debug, Clone, Default)]
pub(crate) struct ScopePolicy {
    system: Option<Layer>,
    global: Option<Layer>,
    project: Option<Layer>,
    /// Every file read for the policy, in layer order, whether or not it exists or sets the key.
    files: Vec<ReadFile>,
}

/// One file [`ScopePolicy::read`] looked at.
#[derive(Debug, Clone)]
struct ReadFile {
    role: &'static str,
    path: PathBuf,
    present: bool,
}

/// The system file's whole shape: anything but `registry.scopes.allow` is refused, so an
/// administrator never believes a key there is enforced when `mur` does not read it.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemConfig {
    registry: SystemRegistry,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemRegistry {
    scopes: SystemScopes,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SystemScopes {
    allow: Vec<String>,
}

static WARNED: Once = Once::new();

impl ScopePolicy {
    /// The policy of a command that reads both config files: the system file, the global file,
    /// then the project file. Prints, once per process, each entry that has no effect.
    pub(crate) fn load() -> Result<Self, CliError> {
        let policy = Self::read(
            &system_config_path(),
            &mur_config_path()?,
            Some(&project_mur_config_path()?),
        )?;
        policy.warn_once();
        Ok(policy)
    }

    /// The policy of a command that reads only the global config file, as `mur deploy` does.
    #[cfg(any(feature = "beta-mur-deploy", test))]
    pub(crate) fn load_global() -> Result<Self, CliError> {
        let policy = Self::read(&system_config_path(), &mur_config_path()?, None)?;
        policy.warn_once();
        Ok(policy)
    }

    fn read(system: &Path, global: &Path, project: Option<&Path>) -> Result<Self, CliError> {
        let mut files = vec![ReadFile {
            role: "system",
            path: system.to_path_buf(),
            present: system.exists(),
        }];
        let system = read_system_layer(system)?;
        let mut user_layer = |role: &'static str, path: &Path| -> Result<Option<Layer>, CliError> {
            let config = read_mur_config_file(path)?;
            files.push(ReadFile {
                role,
                path: path.to_path_buf(),
                present: config.is_some(),
            });
            match config {
                Some(config) => file_layer(path, config.registry.scopes.as_ref()),
                None => Ok(None),
            }
        };
        let global = user_layer("global", global)?;
        let project = match project {
            Some(path) => user_layer("project", path)?,
            None => None,
        };
        Ok(Self {
            system,
            global,
            project,
            files,
        })
    }

    /// What `mur config scopes` prints: the scopes allowed, then each file read and what it sets.
    pub(crate) fn render(&self) -> String {
        let effective = match self.effective() {
            None => format!("{MURMUR_SCOPE} (no config file sets {KEY})"),
            Some(Allow::All) => "every scope".to_string(),
            Some(Allow::Only(scopes)) if scopes.is_empty() => "no scope".to_string(),
            Some(Allow::Only(scopes)) => scopes.into_iter().collect::<Vec<_>>().join(", "),
        };
        let mut out = format!("Allowed scopes: {effective}\n");
        let width = self
            .files
            .iter()
            .map(|file| file.path.display().to_string().chars().count())
            .max()
            .unwrap_or(0);
        for file in &self.files {
            let layer = match file.role {
                "system" => &self.system,
                "global" => &self.global,
                _ => &self.project,
            };
            let sets = match (file.present, layer) {
                (false, _) => "no file".to_string(),
                (true, None) => format!("does not set {KEY}"),
                (true, Some(layer)) => match &layer.allow {
                    Allow::All => format!("{ALLOW_ALL}, every scope"),
                    Allow::Only(scopes) if scopes.is_empty() => "[], no scope".to_string(),
                    Allow::Only(scopes) => scopes.iter().cloned().collect::<Vec<_>>().join(", "),
                },
            };
            let path = file.path.display().to_string();
            out.push_str(&format!("  {:<7}  {path:<width$}  {sets}\n", file.role));
        }
        out
    }

    /// The scopes allowed, or `None` when no file sets the key and only [`MURMUR_SCOPE`] is.
    fn effective(&self) -> Option<Allow> {
        let base = match (&self.global, &self.system) {
            (Some(global), _) => global.allow.clone(),
            (None, Some(_)) => Allow::All,
            (None, None) if self.project.is_none() => return None,
            (None, None) => Allow::Only(BTreeSet::from([MURMUR_SCOPE.to_string()])),
        };
        Some(
            [&self.system, &self.project]
                .into_iter()
                .flatten()
                .fold(base, |allowed, layer| allowed.intersect(&layer.allow)),
        )
    }

    /// A policy that allows every scope, for tests that build their sources by hand.
    #[cfg(test)]
    pub(crate) fn allow_all() -> Self {
        Self {
            global: Some(Layer {
                file: PathBuf::from("test"),
                allow: Allow::All,
            }),
            ..Self::default()
        }
    }

    /// Whether `scope` may be fetched from.
    pub(crate) fn allows(&self, scope: &str) -> bool {
        self.refusal(scope).is_none()
    }

    /// `E-REG-018` when `scope` may not be fetched from, naming `target`, what was asked for, and
    /// the file that refuses it.
    pub(crate) fn check(&self, scope: &str, target: &str) -> Result<(), CliError> {
        let Some(refusal) = self.refusal(scope) else {
            return Ok(());
        };
        let (reason, hint) = match refusal {
            Refusal::System(layer) => (
                format!("{} allows {}", layer.file.display(), layer.allow.shown()),
                format!(
                    "this host's administrator sets {KEY} in {}; only they can allow '{scope}'",
                    layer.file.display()
                ),
            ),
            Refusal::Global(layer) => (
                format!("{} allows {}", layer.file.display(), layer.allow.shown()),
                format!(
                    "add '{scope}' to {KEY} in {}: `mur config set -g {KEY} {}`",
                    layer.file.display(),
                    widened(&layer.allow, scope)
                ),
            ),
            Refusal::Default => (
                format!("no config file sets {KEY}, so only the {MURMUR_SCOPE} scope is allowed"),
                format!(
                    "allow it with `mur config set -g {KEY} {MURMUR_SCOPE},{scope}`, or every \
                     scope with `mur config set -g {KEY} '{ALLOW_ALL}'`"
                ),
            ),
            Refusal::Project(layer) => (
                format!("{} allows {}", layer.file.display(), layer.allow.shown()),
                format!(
                    "add '{scope}' to {KEY} in {}; a project file only narrows what \
                     ~/.murmur/config.yaml allows",
                    layer.file.display()
                ),
            ),
        };
        Err(CliError::with_hint(
            E_REG_018,
            format!(
                "{target} cannot be fetched: the scope '{scope}' is not allowed, because {reason}"
            ),
            hint,
        ))
    }

    fn refusal(&self, scope: &str) -> Option<Refusal<'_>> {
        if let Some(system) = self
            .system
            .as_ref()
            .filter(|layer| !layer.allow.allows(scope))
        {
            return Some(Refusal::System(system));
        }
        match &self.global {
            Some(global) if !global.allow.allows(scope) => return Some(Refusal::Global(global)),
            None if self.system.is_none() && scope != MURMUR_SCOPE => {
                return Some(Refusal::Default)
            }
            _ => {}
        }
        self.project
            .as_ref()
            .filter(|layer| !layer.allow.allows(scope))
            .map(Refusal::Project)
    }

    /// Each entry a lower layer lists that a higher layer refuses, as the warning that names it.
    fn ineffective(&self) -> Vec<String> {
        let mut warnings = Vec::new();
        if let (Some(system), Some(global)) = (&self.system, &self.global) {
            for scope in narrowed_away(&global.allow, |scope| system.allow.allows(scope)) {
                warnings.push(format!(
                    "warning: {} allows the scope '{scope}' in {KEY}, which {} does not, so it \
                     has no effect",
                    global.file.display(),
                    system.file.display()
                ));
            }
        }
        if let Some(project) = &self.project {
            let above = Self {
                project: None,
                ..self.clone()
            };
            for scope in narrowed_away(&project.allow, |scope| above.allows(scope)) {
                warnings.push(format!(
                    "warning: {} allows the scope '{scope}' in {KEY}, which the files above it do \
                     not, so it has no effect: a project file only narrows the scopes",
                    project.file.display()
                ));
            }
        }
        warnings
    }

    fn warn_once(&self) {
        let warnings = self.ineffective();
        if warnings.is_empty() {
            return;
        }
        WARNED.call_once(|| {
            for warning in warnings {
                capsule_runtime::report_eprintln!("{warning}");
            }
        });
    }
}

/// The scopes `allow` lists that `kept` refuses. `*` lists none by name.
fn narrowed_away(allow: &Allow, kept: impl Fn(&str) -> bool) -> Vec<String> {
    match allow {
        Allow::All => Vec::new(),
        Allow::Only(scopes) => scopes
            .iter()
            .filter(|scope| !kept(scope))
            .cloned()
            .collect(),
    }
}

/// `allow` with `scope` added, as `mur config set` takes it.
fn widened(allow: &Allow, scope: &str) -> String {
    let mut scopes = match allow {
        Allow::All => BTreeSet::new(),
        Allow::Only(scopes) => scopes.clone(),
    };
    scopes.insert(scope.to_string());
    scopes.into_iter().collect::<Vec<_>>().join(",")
}

/// The system layer, or `None` with no file there. A file that exists and cannot be read fails
/// the command rather than lifting the ceiling.
fn read_system_layer(path: &Path) -> Result<Option<Layer>, CliError> {
    let raw = match std::fs::read_to_string(path) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CliError::new(
                E_IO_003,
                format!("failed to read {}: {error}", path.display()),
            ))
        }
    };
    let config = serde_norway::from_str::<SystemConfig>(&raw).map_err(|error| {
        CliError::with_hint(
            E_CFG_003,
            format!("{} cannot be used: {error}", path.display()),
            format!("this file holds only {KEY}: `registry:` › `scopes:` › `allow: [<scope>, …]`"),
        )
    })?;
    file_layer(
        path,
        Some(&ScopesConfig {
            allow: Some(config.registry.scopes.allow),
        }),
    )
}

/// The layer `scopes` sets in the file at `path`, or `E-CFG-003` naming the entry it cannot use.
fn file_layer(path: &Path, scopes: Option<&ScopesConfig>) -> Result<Option<Layer>, CliError> {
    let Some(scopes) = scopes else {
        return Ok(None);
    };
    let file = path.display();
    let Some(entries) = &scopes.allow else {
        return Err(CliError::with_hint(
            E_CFG_003,
            format!("{file} sets registry.scopes with no allow list"),
            format!("set {KEY} to the scopes to fetch from, `[]` for none or `['{ALLOW_ALL}']` for every scope"),
        ));
    };
    let allow = parse_allow(entries).map_err(|(index, reason)| {
        CliError::with_hint(
            E_CFG_003,
            format!("{file}: {KEY}[{index}] {reason}"),
            format!(
                "each entry is a scope, such as `{MURMUR_SCOPE}`, or `{ALLOW_ALL}` for every scope"
            ),
        )
    })?;
    Ok(Some(Layer {
        file: path.to_path_buf(),
        allow,
    }))
}

/// `entries` as a list, or the index of the first entry it cannot use and why.
pub(crate) fn parse_allow(entries: &[String]) -> Result<Allow, (usize, String)> {
    let mut scopes = BTreeSet::new();
    let mut all = false;
    for (index, entry) in entries.iter().enumerate() {
        let entry = entry.trim();
        if entry == ALLOW_ALL {
            all = true;
        } else if entry == LOCAL_SCOPE {
            return Err((
                index,
                format!(
                    "is '{LOCAL_SCOPE}', which is never fetched: an artifact installed from a file \
                     or by `mur publish` is always usable"
                ),
            ));
        } else if let Some(reason) = artifact_name_format_error(entry) {
            return Err((index, format!("'{entry}' is not a scope: it {reason}")));
        } else {
            scopes.insert(entry.to_string());
        }
    }
    Ok(if all { Allow::All } else { Allow::Only(scopes) })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(file: &str, entries: &[&str]) -> Option<Layer> {
        let entries: Vec<String> = entries.iter().map(|entry| entry.to_string()).collect();
        Some(Layer {
            file: PathBuf::from(file),
            allow: parse_allow(&entries).unwrap(),
        })
    }

    fn policy(system: Option<Layer>, global: Option<Layer>, project: Option<Layer>) -> ScopePolicy {
        ScopePolicy {
            system,
            global,
            project,
            files: Vec::new(),
        }
    }

    fn refused(policy: &ScopePolicy, scope: &str) -> CliError {
        policy
            .check(scope, "ana/tool-git@1.0.0")
            .expect_err("the scope is refused")
    }

    #[test]
    fn with_no_file_only_the_murmur_scope_is_allowed() {
        let policy = ScopePolicy::default();
        assert!(policy.allows(MURMUR_SCOPE));
        let error = refused(&policy, "ana");
        assert_eq!(error.code, E_REG_018);
        assert_eq!(
            error.message,
            "ana/tool-git@1.0.0 cannot be fetched: the scope 'ana' is not allowed, because no \
             config file sets registry.scopes.allow, so only the murmur scope is allowed"
        );
        assert!(
            error
                .hint
                .as_deref()
                .unwrap()
                .contains("`mur config set -g registry.scopes.allow murmur,ana`"),
            "{error:?}"
        );
    }

    #[test]
    fn the_global_list_replaces_the_default() {
        let policy = policy(
            None,
            layer("/home/ana/.murmur/config.yaml", &["acme"]),
            None,
        );
        assert!(policy.allows("acme"));
        assert!(!policy.allows(MURMUR_SCOPE));
        let error = refused(&policy, "ana");
        assert!(
            error
                .message
                .ends_with("because /home/ana/.murmur/config.yaml allows only acme"),
            "{error:?}"
        );
        assert!(
            error
                .hint
                .as_deref()
                .unwrap()
                .contains("`mur config set -g registry.scopes.allow acme,ana`"),
            "{error:?}"
        );
    }

    #[test]
    fn a_wildcard_allows_every_scope_and_an_empty_list_none() {
        let all = policy(None, layer("g", &["*"]), None);
        assert!(all.allows("anyone"));
        let none = policy(None, layer("g", &[]), None);
        assert!(!none.allows(MURMUR_SCOPE));
        assert!(refused(&none, MURMUR_SCOPE)
            .message
            .ends_with("g allows no scope"));
    }

    #[test]
    fn a_project_file_narrows_and_never_widens() {
        let narrowed = policy(None, layer("g", &["murmur", "acme"]), layer("p", &["acme"]));
        assert!(narrowed.allows("acme"));
        assert!(!narrowed.allows(MURMUR_SCOPE));
        assert!(refused(&narrowed, MURMUR_SCOPE)
            .message
            .ends_with("because p allows only acme"));

        let widened = policy(None, layer("g", &["acme"]), layer("p", &["acme", "ana"]));
        assert!(!widened.allows("ana"));
        assert!(refused(&widened, "ana")
            .message
            .ends_with("because g allows only acme"));
        assert_eq!(
            widened.ineffective(),
            ["warning: p allows the scope 'ana' in registry.scopes.allow, which the files above \
              it do not, so it has no effect: a project file only narrows the scopes"]
        );

        let wildcard = policy(None, layer("g", &["acme"]), layer("p", &["*"]));
        assert!(wildcard.allows("acme"));
        assert!(!wildcard.allows("ana"));
        assert!(wildcard.ineffective().is_empty());
    }

    #[test]
    fn a_project_file_alone_narrows_the_default() {
        let policy = policy(None, None, layer("p", &["murmur", "acme"]));
        assert!(policy.allows(MURMUR_SCOPE));
        assert!(!policy.allows("acme"));
        assert_eq!(policy.ineffective().len(), 1);
    }

    #[test]
    fn the_system_file_is_a_ceiling_and_replaces_the_default() {
        let system = layer("/etc/murmur/config.yaml", &["acme"]);
        let alone = policy(system.clone(), None, None);
        assert!(alone.allows("acme"));
        assert!(!alone.allows(MURMUR_SCOPE));
        let error = refused(&alone, MURMUR_SCOPE);
        assert!(
            error
                .message
                .ends_with("because /etc/murmur/config.yaml allows only acme"),
            "{error:?}"
        );
        assert!(error.hint.as_deref().unwrap().contains("administrator"));

        let user_widens = policy(system, layer("g", &["*"]), None);
        assert!(user_widens.allows("acme"));
        assert!(!user_widens.allows("ana"));

        let listed = policy(
            layer("/etc/murmur/config.yaml", &["acme"]),
            layer("g", &["acme", "ana"]),
            None,
        );
        assert_eq!(
            listed.ineffective(),
            [
                "warning: g allows the scope 'ana' in registry.scopes.allow, which \
              /etc/murmur/config.yaml does not, so it has no effect"
            ]
        );
    }

    #[test]
    fn an_entry_that_is_no_scope_is_refused() {
        let entries =
            |list: &[&str]| -> Vec<String> { list.iter().map(|e| e.to_string()).collect() };
        assert_eq!(parse_allow(&entries(&["acme", "local"])).unwrap_err().0, 1);
        let (index, reason) = parse_allow(&entries(&["Acme"])).unwrap_err();
        assert_eq!(index, 0);
        assert!(reason.starts_with("'Acme' is not a scope"), "{reason}");
        assert_eq!(parse_allow(&entries(&["acme", "*"])).unwrap(), Allow::All);
    }

    #[test]
    fn a_scopes_block_with_no_allow_list_is_refused() {
        let error =
            file_layer(Path::new("g"), Some(&ScopesConfig { allow: None })).expect_err("refused");
        assert_eq!(error.code, E_CFG_003);
        assert_eq!(error.message, "g sets registry.scopes with no allow list");
    }

    #[test]
    fn render_names_the_allowed_scopes_and_what_each_file_sets() {
        let dir = tempfile::tempdir().unwrap();
        let system = dir.path().join("system.yaml");
        let global = dir.path().join("global.yaml");
        let project = dir.path().join("project.yaml");

        let none = ScopePolicy::read(&system, &global, Some(&project)).unwrap();
        let shown = none.render();
        assert!(
            shown.starts_with(
                "Allowed scopes: murmur (no config file sets registry.scopes.allow)\n"
            ),
            "{shown}"
        );
        assert!(shown.contains("  system "), "{shown}");
        assert_eq!(shown.matches("no file").count(), 3, "{shown}");

        std::fs::write(&system, "registry:\n  scopes:\n    allow: [acme, murmur]\n").unwrap();
        std::fs::write(&global, "registry:\n  scopes:\n    allow: ['*']\n").unwrap();
        std::fs::write(&project, "registry:\n  index_url: https://example.com\n").unwrap();
        let layered = ScopePolicy::read(&system, &global, Some(&project)).unwrap();
        let shown = layered.render();
        let lines: Vec<&str> = shown.lines().collect();
        assert_eq!(lines[0], "Allowed scopes: acme, murmur", "{shown}");
        assert!(lines[1].ends_with("  acme, murmur"), "{shown}");
        assert!(lines[2].ends_with("  *, every scope"), "{shown}");
        assert!(
            lines[3].ends_with("  does not set registry.scopes.allow"),
            "{shown}"
        );

        std::fs::write(&project, "registry:\n  scopes:\n    allow: []\n").unwrap();
        let none_left = ScopePolicy::read(&system, &global, Some(&project)).unwrap();
        assert!(none_left.render().starts_with("Allowed scopes: no scope\n"));
    }

    #[test]
    fn the_system_file_holds_only_the_allow_list() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.yaml");
        assert!(read_system_layer(&path).unwrap().is_none());

        std::fs::write(&path, "registry:\n  scopes:\n    allow: [acme]\n").unwrap();
        let read = read_system_layer(&path).unwrap().unwrap();
        assert!(read.allow.allows("acme"));

        std::fs::write(
            &path,
            "registry:\n  scopes:\n    allow: [acme]\n  index_url: https://example.com\n",
        )
        .unwrap();
        let error = read_system_layer(&path).expect_err("refused");
        assert_eq!(error.code, E_CFG_003);
        assert!(error.message.contains("index_url"), "{error:?}");

        std::fs::write(
            &path,
            "registry:\n  scopes:\n    allow: [acme]\n    deny: [ana]\n",
        )
        .unwrap();
        let error = read_system_layer(&path).expect_err("refused");
        assert_eq!(error.code, E_CFG_003);
        assert!(error.message.contains("deny"), "{error:?}");
    }
}
