use crate::archive::{hash_archive_entries, ArchiveError};
use crate::safety::{display_safe_name, SafetyLimits};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::AtomicBool;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffStatus {
    Added,
    Removed,
    Modified,
    Unchanged,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiffEntry {
    pub path: String,
    pub status: DiffStatus,
    pub left_size: Option<u64>,
    pub right_size: Option<u64>,
    pub left_hash: Option<String>,
    pub right_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArchiveDiffReport {
    pub left_path: String,
    pub right_path: String,
    pub added: usize,
    pub removed: usize,
    pub modified: usize,
    pub unchanged: usize,
    pub entries: Vec<DiffEntry>,
}

/// Compares two archives by normalized entry path, uncompressed size, and streaming SHA-256 hash.
pub fn diff_archives(
    left_path: &Path,
    right_path: &Path,
    limits: &SafetyLimits,
    cancel: &AtomicBool,
) -> Result<ArchiveDiffReport, ArchiveError> {
    let left_map = hash_archive_entries(left_path, limits, cancel)?;
    let right_map = hash_archive_entries(right_path, limits, cancel)?;

    let mut all_keys: BTreeSet<String> = BTreeSet::new();
    all_keys.extend(left_map.keys().cloned());
    all_keys.extend(right_map.keys().cloned());

    let mut added = 0usize;
    let mut removed = 0usize;
    let mut modified = 0usize;
    let mut unchanged = 0usize;
    let mut entries = Vec::with_capacity(all_keys.len());

    for key in all_keys {
        let l = left_map.get(&key);
        let r = right_map.get(&key);
        let (status, left_size, right_size, left_hash, right_hash) = match (l, r) {
            (None, Some((rs, rh))) => {
                added += 1;
                (DiffStatus::Added, None, Some(*rs), None, Some(rh.clone()))
            }
            (Some((ls, lh)), None) => {
                removed += 1;
                (DiffStatus::Removed, Some(*ls), None, Some(lh.clone()), None)
            }
            (Some((ls, lh)), Some((rs, rh))) if ls == rs && lh == rh => {
                unchanged += 1;
                (
                    DiffStatus::Unchanged,
                    Some(*ls),
                    Some(*rs),
                    Some(lh.clone()),
                    Some(rh.clone()),
                )
            }
            (Some((ls, lh)), Some((rs, rh))) => {
                modified += 1;
                (
                    DiffStatus::Modified,
                    Some(*ls),
                    Some(*rs),
                    Some(lh.clone()),
                    Some(rh.clone()),
                )
            }
            (None, None) => continue,
        };
        entries.push(DiffEntry {
            path: display_safe_name(&key),
            status,
            left_size,
            right_size,
            left_hash,
            right_hash,
        });
    }

    Ok(ArchiveDiffReport {
        left_path: display_safe_name(&left_path.to_string_lossy()),
        right_path: display_safe_name(&right_path.to_string_lossy()),
        added,
        removed,
        modified,
        unchanged,
        entries,
    })
}
