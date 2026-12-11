use std::env;
use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::error::{CliError, E_IO_001, E_IO_003};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub(crate) struct DeploymentRecord {
    /// Identifies one provisioned deployment (a VM plus its keys and staging directory), not a
    /// capsule session — a deployment outlives the sessions that run on it. Also the path segment
    /// under `~/.murmur/deploy_keys/` and `deploy_staging/` for that deployment's key and staging
    /// directories.
    pub deployment_id: String,
    pub provider: String,
    pub provider_vm_id: String,
    pub provider_key_id: String,
    pub region: String,
    pub ip: String,
    pub url: String,
    pub manifest_path: String,
    pub started_at: String,
    pub status: String,
    /// The SSH login user the deploy reached the host as: `root`, or a user with passwordless
    /// `sudo`. A record written before deploy took other users reads as `root`.
    #[serde(default = "default_ssh_user")]
    pub ssh_user: String,
    /// The private key the deploy logged in with, as an absolute path; `None` when it used the SSH
    /// agent or the default keys. `mur destroy` logs in with it unless given `--ssh-key`.
    #[serde(default)]
    pub ssh_key: Option<String>,
    /// The fingerprint (`SHA256:…`) of the SSH host key the host presented when this machine last
    /// checked it: at the deploy, or at a `mur destroy` that pinned or accepted it. `None` for a
    /// record written before deploy checked host keys; the next contact pins it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key_fingerprint: Option<String>,
}

fn default_ssh_user() -> String {
    "root".to_string()
}

fn murmur_home() -> Result<PathBuf, CliError> {
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| CliError::new(E_IO_001, "HOME environment variable not set"))?;
    Ok(home.join(".murmur"))
}

pub(crate) fn deployments_path() -> Result<PathBuf, CliError> {
    Ok(murmur_home()?.join("deployments.json"))
}

#[cfg(feature = "beta-mur-deploy")]
pub(crate) fn deploy_keys_dir(deployment_id: &str) -> Result<PathBuf, CliError> {
    Ok(murmur_home()?.join("deploy_keys").join(deployment_id))
}

/// Where `mur deploy` assembles what it uploads for one deployment.
///
/// `deploy.rs` clears this on the way out via its `StagingGuard`, which covers every path that
/// returns — including failures. It does not cover the deploy being killed outright (`SIGKILL`,
/// power loss), where the tree is left holding a full copy of the manifest, workdir and `mur`
/// binary. Named here so `mur destroy` can sweep that orphan when the deployment goes away.
pub(crate) fn deploy_staging_dir(deployment_id: &str) -> Result<PathBuf, CliError> {
    Ok(murmur_home()?.join("deploy_staging").join(deployment_id))
}

pub(crate) fn load_deployments() -> Result<Vec<DeploymentRecord>, CliError> {
    let path = deployments_path()?;
    if !path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(&path)
        .map_err(|e| CliError::new(E_IO_003, format!("failed to read {}: {e}", path.display())))?;
    serde_json::from_str(&raw)
        .map_err(|e| CliError::new(E_IO_003, format!("deployments.json is malformed: {e}")))
}

/// Create `path` if missing and hold it at `0700`, as `E-IO-003` naming the path on failure.
#[cfg(feature = "beta-mur-deploy")]
fn hold_private_dir(path: &std::path::Path) -> Result<(), CliError> {
    capsule_runtime::murmur_home::hold_private_dir(path).map_err(|reason| {
        CliError::new(
            E_IO_003,
            format!("failed to hold {} owner-only: {reason}", path.display()),
        )
    })
}

/// Writes `~/.murmur/deployments.json` at `0600` inside a `~/.murmur` held at `0700`.
#[cfg(feature = "beta-mur-deploy")]
pub(crate) fn save_deployments(records: &[DeploymentRecord]) -> Result<(), CliError> {
    let path = deployments_path()?;
    hold_private_dir(&murmur_home()?)?;
    let json = serde_json::to_string_pretty(records)
        .map_err(|e| CliError::new(E_IO_003, format!("failed to serialize deployments: {e}")))?;

    // Write-then-rename, the same shape as `write_lockfile_atomic`. A torn `deployments.json` is
    // not a recoverable inconvenience: `load_deployments` fails closed on malformed JSON, so a
    // partial write takes out `mur deploy ls` and `mur destroy` for *every* deployment at once,
    // leaving running VMs with no record of how to reach them. The rename is atomic within the
    // directory.
    capsule_runtime::murmur_home::write_private_file(&path, json.as_bytes()).map_err(|reason| {
        CliError::new(
            E_IO_003,
            format!("failed to write {}: {reason}", path.display()),
        )
    })
}

/// Creates [`deploy_staging_dir`] for `deployment_id`, holding `~/.murmur`, `deploy_staging` and
/// the deployment's own directory at `0700`, oldest first. The tree receives a copy of the
/// manifest, the workdir and the `mur` binary.
#[cfg(feature = "beta-mur-deploy")]
pub(crate) fn create_deploy_staging_dir(deployment_id: &str) -> Result<PathBuf, CliError> {
    let staging = deploy_staging_dir(deployment_id)?;
    hold_private_dir(&murmur_home()?)?;
    if let Some(root) = staging.parent() {
        hold_private_dir(root)?;
    }
    hold_private_dir(&staging)?;
    Ok(staging)
}

#[cfg(feature = "beta-mur-deploy")]
pub(crate) fn append_deployment(record: DeploymentRecord) -> Result<(), CliError> {
    let mut records = load_deployments()?;
    records.push(record);
    save_deployments(&records)
}

/// The record `id_or_prefix` names: the one whose id it is, else the only one whose id starts with
/// it. `None` when no record matches; an `E-IO-003` listing the candidates when a prefix matches
/// more than one. Changes nothing.
#[cfg(feature = "beta-mur-deploy")]
pub(crate) fn find_deployment(id_or_prefix: &str) -> Result<Option<DeploymentRecord>, CliError> {
    let records = load_deployments()?;
    if let Some(exact) = records.iter().find(|r| r.deployment_id == id_or_prefix) {
        return Ok(Some(exact.clone()));
    }
    // Prefix match — lets users pass the short form shown in the box (e.g. "dep_019e9d85").
    let matches: Vec<&DeploymentRecord> = records
        .iter()
        .filter(|r| r.deployment_id.starts_with(id_or_prefix))
        .collect();
    match matches.as_slice() {
        [] => Ok(None),
        [only] => Ok(Some((*only).clone())),
        _ => {
            let candidates = matches
                .iter()
                .map(|r| r.deployment_id.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            Err(CliError::new(
                E_IO_003,
                format!(
                    "ambiguous prefix '{id_or_prefix}' matches multiple deployments: {candidates}"
                ),
            ))
        }
    }
}

/// Every record whose `ip` is exactly `host`, in file order, whatever its provider or stored
/// status. This is deploy's local, literal pre-check, made before anything is sent: a hostname and
/// the address it resolves to are different hosts here. Which deployments a host holds, whatever
/// name reaches it, the host itself answers (`deploy.rs`, `build_host_deployments_probe`).
#[cfg(feature = "beta-mur-deploy")]
pub(crate) fn deployments_on_host(host: &str) -> Result<Vec<DeploymentRecord>, CliError> {
    Ok(load_deployments()?
        .into_iter()
        .filter(|r| r.ip == host)
        .collect())
}

/// Removes the record whose id is exactly `deployment_id`, when there is one.
#[cfg(feature = "beta-mur-deploy")]
pub(crate) fn remove_deployment(deployment_id: &str) -> Result<(), CliError> {
    let mut records = load_deployments()?;
    records.retain(|r| r.deployment_id != deployment_id);
    save_deployments(&records)
}

/// The host and port of a record's `url`, an IPv6 host without its brackets. `None` when the text
/// is not a URL with a host and a non-zero port (written out, or its scheme's default).
pub(crate) fn url_host_port(url: &str) -> Option<(String, u16)> {
    let url = url::Url::parse(url).ok()?;
    let host = url.host_str()?.trim_matches(['[', ']']).to_string();
    let port = url.port_or_known_default().filter(|&port| port != 0)?;
    Some((host, port))
}

/// The port of `record`'s door, from its `url`; `None` when the URL names none.
pub(crate) fn record_port(record: &DeploymentRecord) -> Option<u16> {
    url_host_port(&record.url).map(|(_, port)| port)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record() -> DeploymentRecord {
        DeploymentRecord {
            deployment_id: "dep_018f4b2c1234567890abcdef12345678".to_string(),
            provider: "manual".to_string(),
            provider_vm_id: String::new(),
            provider_key_id: String::new(),
            region: String::new(),
            ip: "1.2.3.4".to_string(),
            url: "https://1.2.3.4:8080".to_string(),
            manifest_path: "/tmp/murmur.yaml".to_string(),
            started_at: "2026-06-03T00:00:00Z".to_string(),
            status: "running".to_string(),
            ssh_user: "root".to_string(),
            ssh_key: None,
            host_key_fingerprint: None,
        }
    }

    #[test]
    fn deployments_are_written_with_a_deployment_id_field() {
        let json = serde_json::to_string(&record()).unwrap();
        assert!(json.contains("\"deployment_id\""), "got: {json}");
    }

    #[cfg(feature = "beta-mur-deploy")]
    use crate::config::test_env::{mode_of, set_mode, EnvGuard};

    #[cfg(feature = "beta-mur-deploy")]
    #[test]
    fn save_deployments_writes_an_owner_only_file_in_an_owner_only_home() {
        let home = tempfile::tempdir().unwrap();
        let _guard = EnvGuard::set_up(home.path(), home.path());
        let murmur = home.path().join(".murmur");
        fs::create_dir(&murmur).unwrap();
        set_mode(&murmur, 0o755);
        let path = murmur.join("deployments.json");
        fs::write(&path, "[]").unwrap();
        set_mode(&path, 0o644);

        save_deployments(&[record()]).unwrap();

        assert_eq!(mode_of(&murmur), 0o700);
        assert_eq!(mode_of(&path), 0o600);
        assert_eq!(load_deployments().unwrap().len(), 1);
    }

    #[cfg(feature = "beta-mur-deploy")]
    #[test]
    fn deploy_staging_dir_is_created_owner_only() {
        let home = tempfile::tempdir().unwrap();
        let _guard = EnvGuard::set_up(home.path(), home.path());
        let murmur = home.path().join(".murmur");
        fs::create_dir_all(murmur.join("deploy_staging")).unwrap();
        set_mode(&murmur, 0o755);
        set_mode(&murmur.join("deploy_staging"), 0o755);

        let staging = create_deploy_staging_dir("dep_0123").unwrap();

        assert_eq!(staging, murmur.join("deploy_staging").join("dep_0123"));
        for dir in [&murmur, &murmur.join("deploy_staging"), &staging] {
            assert_eq!(mode_of(dir), 0o700, "{}", dir.display());
        }
    }
}
