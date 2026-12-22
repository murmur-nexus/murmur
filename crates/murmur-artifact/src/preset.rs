//! A preset: a `.mur.zip` whose packed `murmur.yaml` declares `runtime: preset`.
//!
//! `mur` stores, indexes and installs a preset as one opaque archive. It reads the root
//! `murmur.yaml` and nothing else of it: the folders and files beside it are nexus's to read.
//! What `mur` does hold every entry to, before a preset is stored or indexed, is
//! [`check_preset_entries`], so that whatever later unpacks the archive cannot be led outside
//! its target folder by it.

use std::collections::BTreeMap;
use std::io::{self, Cursor, Read};

use thiserror::Error;
use zip::read::ZipReadOptions;
use zip::ZipArchive;

use crate::zip_guard::{max_artifact_decompressed_bytes, normalized_entry_name, ZipGuardError};

/// The `runtime:` a preset's `murmur.yaml` declares.
pub const PRESET_RUNTIME: &str = "preset";

/// Why a preset archive is refused. Each reason names the entry at fault.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum PresetEntryError {
    #[error("entry '{entry}' is an absolute path")]
    AbsolutePath { entry: String },
    #[error("entry '{entry}' has an unsafe path: {reason}")]
    UnsafePath { entry: String, reason: String },
    #[error("entry '{entry}' is a symlink")]
    Symlink { entry: String },
    #[error("entry '{entry}' names the same path as entry '{first}'")]
    Duplicate { entry: String, first: String },
    #[error("entry '{entry}' takes its entries past the {limit}-byte decompression ceiling")]
    TooLarge { entry: String, limit: u64 },
    /// The archive cannot be walked: it is not a zip, two entries carry one exact name (which the
    /// zip reader reports only here), or an entry's local header disagrees with the central
    /// directory.
    #[error("the archive cannot be read entry by entry: {reason}")]
    Unreadable { reason: String },
}

/// Hold every entry of the preset archive `bytes` to the rules a store or an index requires
/// before it keeps the archive: no entry name starting with `/` or holding a `..` component, no
/// symlink entry, no two file entries naming one path, and no more than
/// [`max_artifact_decompressed_bytes`] decompressed across all entries. Directory entries are
/// allowed. Entry contents are counted, never kept.
pub fn check_preset_entries(bytes: &[u8]) -> Result<(), PresetEntryError> {
    let unreadable = |reason: String| PresetEntryError::Unreadable { reason };
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|error| unreadable(error.to_string()))?;
    let limit = max_artifact_decompressed_bytes();
    let mut total: u64 = 0;
    let mut seen: BTreeMap<String, String> = BTreeMap::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index_with_options(
                index,
                ZipReadOptions::new().enforce_header_consistency(true),
            )
            .map_err(|error| unreadable(error.to_string()))?;
        let raw = entry
            .name()
            .map_err(|error| unreadable(error.to_string()))?
            .into_owned();
        if raw.starts_with('/') {
            return Err(PresetEntryError::AbsolutePath { entry: raw });
        }
        let normalized = normalized_entry_name(&raw).map_err(|error| match error {
            ZipGuardError::UnsafeEntryPath { reason, .. } => PresetEntryError::UnsafePath {
                entry: raw.clone(),
                reason,
            },
            other => unreadable(other.to_string()),
        })?;
        if entry.is_symlink() {
            return Err(PresetEntryError::Symlink { entry: raw });
        }
        if entry.is_dir() {
            continue;
        }
        if let Some(first) = seen.insert(normalized, raw.clone()) {
            return Err(PresetEntryError::Duplicate { entry: raw, first });
        }
        let remaining = limit.saturating_sub(total);
        let read = io::copy(
            &mut entry.by_ref().take(remaining.saturating_add(1)),
            &mut io::sink(),
        )
        .map_err(|error| unreadable(format!("entry '{raw}': {error}")))?;
        total = total.saturating_add(read);
        if total > limit {
            return Err(PresetEntryError::TooLarge { entry: raw, limit });
        }
    }
    Ok(())
}
