//! The lead work folder a roster lends, read-only, to a member with `reads_lead: true`: the
//! directory the formation's entry member runs in.
//!
//! The folder is checked by the same rules as an operator's `host_paths` entry at `read` access
//! ([`host_paths::resolve_host_paths`]), and enforced by the same mechanisms: a read-only Landlock
//! rule on `scoped`, a read-only bind at its own path on `sealed`. What it adds is the guarantee
//! that nothing makes the folder writable to the member: a launch whose operator `host_paths`
//! would, or whose tier enforces no filesystem rule, is refused.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::host_paths::{
    self, DeclaredHostPath, HostPath, HostPathAccess, HostPathContext, HostPathMechanism,
};

/// How the lead folder is named in its [`HostPath::declared`], and so in every refusal of it.
pub const LEAD_FOLDER_DECLARED: &str = "lead work folder";

/// Why a lead folder cannot be lent read-only. `E-ROS-010` in the CLI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeadFolderRefusal {
    /// The member it was to be lent to, when the refusing step knows it.
    pub member: Option<String>,
    /// The folder, canonical when it resolved.
    pub path: PathBuf,
    pub reason: String,
}

impl fmt::Display for LeadFolderRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the lead work folder {} cannot be lent",
            self.path.display()
        )?;
        if let Some(member) = &self.member {
            write!(f, " to member '{member}'")?;
        }
        write!(f, " read-only: {}", self.reason)
    }
}

impl std::error::Error for LeadFolderRefusal {}

/// `session_start.effective_grants.lead_folder` and `--explain-scope --json`'s `lead_folder`.
/// Every key is always serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LeadFolderReport {
    /// The folder, canonical.
    pub path: String,
    /// Always `read`.
    pub access: HostPathAccess,
    pub mechanism: HostPathMechanism,
    /// The credential locations the folder reaches, joined with `, `, or `null`.
    pub credential_location: Option<String>,
}

impl LeadFolderReport {
    #[must_use]
    pub fn new(lead: &HostPath, mechanism: HostPathMechanism) -> Self {
        Self {
            path: lead.path.display().to_string(),
            access: lead.access,
            mechanism,
            credential_location: lead.credential_location(),
        }
    }
}

/// `path` resolved and checked as a `read` host path against `context`: an absolute, existing
/// directory that is not `/`, a system path or `/tmp`, does not reach the record-seal keys, and
/// does not lie inside `context.workdir`.
pub fn resolve_lead_folder(
    path: &Path,
    context: &HostPathContext<'_>,
) -> Result<HostPath, LeadFolderRefusal> {
    if !path.is_absolute() {
        return Err(LeadFolderRefusal {
            member: None,
            path: path.to_path_buf(),
            reason: "is not an absolute path".to_string(),
        });
    }
    let declared = DeclaredHostPath {
        index: 0,
        declared: LEAD_FOLDER_DECLARED.to_string(),
        expanded: path.to_path_buf(),
        access: HostPathAccess::Read,
    };
    let mut resolved = host_paths::resolve_host_paths(std::slice::from_ref(&declared), context)
        .map_err(|refusal| LeadFolderRefusal {
            member: None,
            path: refusal.resolved.unwrap_or_else(|| path.to_path_buf()),
            reason: refusal.reason,
        })?;
    Ok(resolved.remove(0))
}

/// Refuses an operator `host_paths` entry at `read-write` access that is, lies under, or contains
/// the lead folder: through it the member could write there. A `read` entry may overlap it.
pub fn check_operator_overlap(
    lead: &HostPath,
    operator: &[HostPath],
) -> Result<(), LeadFolderRefusal> {
    let Some(entry) = operator.iter().find(|entry| {
        entry.access == HostPathAccess::ReadWrite
            && (entry.path.starts_with(&lead.path) || lead.path.starts_with(&entry.path))
    }) else {
        return Ok(());
    };
    Err(LeadFolderRefusal {
        member: None,
        path: lead.path.clone(),
        reason: format!(
            "the host_paths entry {} ({}) is read-write over it, so the member could write inside \
             the lead folder; make that entry `access: read`, or name a folder that does not \
             overlap the lead folder",
            entry.declared,
            entry.path.display()
        ),
    })
}

/// Refuses a tier whose mechanism enforces no filesystem rule: there the lead folder would not be
/// read-only, because nothing is. The returned refusal's `path` is empty; the caller names it.
pub fn check_lead_folder_tier(mechanism: HostPathMechanism) -> Result<(), LeadFolderRefusal> {
    match mechanism {
        HostPathMechanism::Landlock | HostPathMechanism::Bind => Ok(()),
        HostPathMechanism::None => Err(LeadFolderRefusal {
            member: None,
            path: PathBuf::new(),
            reason: "the member's containment tier enforces no filesystem rule, so nothing would \
                     keep the folder read-only; run the formation at `scoped` or `sealed`"
                .to_string(),
        }),
    }
}

/// The `W-SEC-035` line for a lead folder reaching a credential location, or `None` when it
/// reaches none.
#[must_use]
pub fn credential_warning(lead: &HostPath) -> Option<String> {
    use murmur_artifact::{security_warning_link, W_SEC_035};
    let locations = lead.credential_location()?;
    Some(format!(
        "warning[{W_SEC_035}]: the lead work folder {} reaches the credential location {}, so \
         every member with `reads_lead: true` can read it ({})",
        lead.path.display(),
        locations,
        security_warning_link(W_SEC_035)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{host_path_mechanism, EnforcementTier};

    #[test]
    fn a_tier_without_a_filesystem_rule_refuses_a_lead_folder() {
        let tiers = [
            EnforcementTier::KernelSealed,
            EnforcementTier::KernelFull,
            EnforcementTier::KernelSeccompOnly,
            EnforcementTier::EnvironmentOnly,
            EnforcementTier::Unconfined,
        ];
        for tier in tiers {
            // Exhaustive, so a new tier must be placed on one side or the other here.
            let holds = match tier {
                EnforcementTier::KernelSealed | EnforcementTier::KernelFull => true,
                EnforcementTier::KernelSeccompOnly
                | EnforcementTier::EnvironmentOnly
                | EnforcementTier::Unconfined => false,
            };
            let checked = check_lead_folder_tier(host_path_mechanism(tier));
            assert_eq!(checked.is_ok(), holds, "{tier:?}: {checked:?}");
        }
    }

    fn host_path(path: &str, access: HostPathAccess) -> HostPath {
        HostPath {
            declared: path.to_string(),
            path: PathBuf::from(path),
            access,
            credential_locations: Vec::new(),
        }
    }

    #[test]
    fn only_a_read_write_entry_overlapping_the_lead_folder_is_refused() {
        let lead = host_path("/srv/proj", HostPathAccess::Read);
        for (entry, access, refused) in [
            ("/srv/proj", HostPathAccess::ReadWrite, true),
            ("/srv/proj/src", HostPathAccess::ReadWrite, true),
            ("/srv", HostPathAccess::ReadWrite, true),
            ("/srv/proj", HostPathAccess::Read, false),
            ("/srv", HostPathAccess::Read, false),
            ("/srv/project", HostPathAccess::ReadWrite, false),
            ("/srv/other", HostPathAccess::ReadWrite, false),
        ] {
            let checked = check_operator_overlap(&lead, &[host_path(entry, access)]);
            assert_eq!(checked.is_err(), refused, "{entry} {access}: {checked:?}");
        }
    }
}
