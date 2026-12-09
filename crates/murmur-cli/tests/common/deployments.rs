//! The deploying machine's deployment state for `mur deploy ls` and `mur destroy` tests: a `HOME`
//! with `mur-deploy` enabled, `~/.murmur/deployments.json`, and the per-deployment key and staging
//! directories `mur destroy` sweeps.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

/// Writes `~/.murmur/config.yaml` under `home` with `mur-deploy` enabled, so `mur` accepts the
/// `deploy` and `destroy` commands.
pub fn enable_deploy_beta(home: &Path) {
    let config_dir = home.join(".murmur");
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(
        config_dir.join("config.yaml"),
        "beta:\n  enabled:\n    - mur-deploy\n",
    )
    .unwrap();
}

pub fn deployments_json_path(home: &Path) -> PathBuf {
    home.join(".murmur").join("deployments.json")
}

/// A `manual` record without `ssh_user` and `ssh_key`, which a reader defaults to `root` and none.
pub fn record(deployment_id: &str, ip: &str, url: &str) -> Value {
    serde_json::json!({
        "deployment_id": deployment_id,
        "provider": "manual",
        "provider_vm_id": "",
        "provider_key_id": "",
        "region": "",
        "ip": ip,
        "url": url,
        "manifest_path": "/tmp/murmur.yaml",
        "started_at": "2026-06-03T00:00:00Z",
        "status": "running"
    })
}

/// Writes `deployments.json` under `home` holding `records`.
pub fn write_records(home: &Path, records: &[Value]) {
    let path = deployments_json_path(home);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, serde_json::to_string_pretty(records).unwrap()).unwrap();
}

/// Writes `deployments.json` with one [`record`] per `(deployment_id, ip)` pair, each with the URL
/// `https://<ip>:8080`.
pub fn write_deployments(home: &Path, deployments: &[(&str, &str)]) {
    let records: Vec<Value> = deployments
        .iter()
        .map(|(id, ip)| record(id, ip, &format!("https://{ip}:8080")))
        .collect();
    write_records(home, &records);
}

pub fn read_deployments(home: &Path) -> Vec<Value> {
    let raw = fs::read_to_string(deployments_json_path(home)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

/// The key directory `mur destroy` must remove for `deployment_id`, named after the full id.
pub fn deploy_keys_dir(home: &Path, deployment_id: &str) -> PathBuf {
    home.join(".murmur").join("deploy_keys").join(deployment_id)
}

/// The staging counterpart of [`deploy_keys_dir`], likewise keyed by the full id.
pub fn deploy_staging_dir(home: &Path, deployment_id: &str) -> PathBuf {
    home.join(".murmur")
        .join("deploy_staging")
        .join(deployment_id)
}

/// Populates the key and staging directories `mur destroy` sweeps, each holding a file so an
/// empty-directory removal cannot pass for a real one.
pub fn seed_deployment_dirs(home: &Path, deployment_id: &str) {
    let keys = deploy_keys_dir(home, deployment_id);
    fs::create_dir_all(&keys).unwrap();
    fs::write(keys.join("id_ed25519"), "-----BEGIN PRIVATE KEY-----\n").unwrap();

    let staging = deploy_staging_dir(home, deployment_id);
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("murmur.yaml"), "name: test-agent\n").unwrap();
}
