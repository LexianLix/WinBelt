use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;
use winbelt_core::path::strip_verbatim_prefix;
use winbelt_core::{Result, WinBeltError};

const MAX_SNAPSHOT_FILES: usize = 5_000;
const MAX_SINGLE_FILE_BYTES: u64 = 5 * 1024 * 1024; // 5 MB

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotMeta {
    pub id: String,
    pub workspace: String,
    pub created_epoch: u64,
    pub file_count: usize,
    pub total_bytes: u64,
    /// Legacy manifests cannot prove that all original files were captured.
    #[serde(default)]
    pub complete: bool,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackReport {
    pub snapshot_id: String,
    pub workspace: String,
    pub restored_files: usize,
    pub dry_run: bool,
    pub deletion_enabled: bool,
    pub removed_new_files: usize,
}

pub fn snapshots_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("winbelt").join("snapshots");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn should_skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git" | "target" | "node_modules" | ".venv" | "__pycache__" | ".next" | "dist"
    )
}

/// Create a lightweight rollback snapshot of workspace source files before running an agent command.
pub fn create_snapshot(workspace: &Path) -> Result<SnapshotMeta> {
    let ws = strip_verbatim_prefix(&fs::canonicalize(workspace)?);
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let now = elapsed.as_secs();
    let id = format!(
        "snap-{now}-{:09}-{}",
        elapsed.subsec_nanos(),
        std::process::id()
    );

    let snap_root = snapshots_dir().join(&id);
    let files_root = snap_root.join("files");
    fs::create_dir(&snap_root)?;
    fs::create_dir(&files_root)?;
    let mut complete = true;

    let mut files = Vec::new();
    let mut total_bytes = 0u64;

    let walker = WalkDir::new(&ws)
        .max_depth(8)
        .into_iter()
        .filter_entry(|e| {
            if e.depth() > 0 && e.file_type().is_dir() {
                let name = e.file_name().to_string_lossy();
                return !should_skip_dir(&name);
            }
            true
        });

    for entry in walker {
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        if files.len() >= MAX_SNAPSHOT_FILES {
            complete = false;
            break;
        }
        if entry.file_type().is_dir() {
            continue;
        }
        if !entry.file_type().is_file() {
            complete = false;
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            complete = false;
            continue;
        };
        if meta.len() > MAX_SINGLE_FILE_BYTES {
            complete = false;
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(&ws) else {
            complete = false;
            continue;
        };
        let dst = files_root.join(rel);
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::copy(entry.path(), &dst).is_ok() {
            total_bytes += meta.len();
            files.push(rel.display().to_string().replace('\\', "/"));
        } else {
            complete = false;
        }
    }

    let meta = SnapshotMeta {
        id: id.clone(),
        workspace: ws.display().to_string(),
        created_epoch: now,
        file_count: files.len(),
        total_bytes,
        complete,
        files,
    };
    let manifest_json =
        serde_json::to_string_pretty(&meta).map_err(|e| WinBeltError::Config(e.to_string()))?;
    fs::write(snap_root.join("manifest.json"), manifest_json)?;

    Ok(meta)
}

pub fn list_snapshots() -> Result<Vec<SnapshotMeta>> {
    let root = snapshots_dir();
    let mut out = Vec::new();
    if let Ok(rd) = fs::read_dir(&root) {
        for entry in rd.flatten() {
            let mpath = entry.path().join("manifest.json");
            if let Ok(raw) = fs::read_to_string(&mpath)
                && let Ok(meta) = serde_json::from_str::<SnapshotMeta>(&raw)
            {
                out.push(meta);
            }
        }
    }
    out.sort_by(|a, b| {
        b.created_epoch
            .cmp(&a.created_epoch)
            .then_with(|| b.id.cmp(&a.id))
    });
    Ok(out)
}

/// Restore a workspace back to a previous snapshot (restoring modified/deleted files and removing newly created ones).
pub fn rollback_snapshot(
    snapshot_id: Option<&str>,
    workspace_filter: Option<&Path>,
) -> Result<RollbackReport> {
    rollback_with_options(snapshot_id, workspace_filter, false)
}

pub fn rollback_with_options(
    snapshot_id: Option<&str>,
    workspace_filter: Option<&Path>,
    dry_run: bool,
) -> Result<RollbackReport> {
    let scope = match (snapshot_id, workspace_filter) {
        (Some(_), None) => None,
        (_, path) => Some(strip_verbatim_prefix(&fs::canonicalize(
            path.unwrap_or(Path::new(".")),
        )?)),
    };
    let target = list_snapshots()?
        .into_iter()
        .find(|s| {
            snapshot_id.is_none_or(|id| s.id == id)
                && scope
                    .as_ref()
                    .is_none_or(|ws| Path::new(&s.workspace) == ws)
        })
        .ok_or_else(|| {
            WinBeltError::Message(format!(
                "No matching snapshot for id={snapshot_id:?}, workspace={scope:?}"
            ))
        })?;
    apply_snapshot(target, dry_run)
}

fn apply_snapshot(target: SnapshotMeta, dry_run: bool) -> Result<RollbackReport> {
    let ws = PathBuf::from(&target.workspace);
    let files_root = snapshots_dir().join(&target.id).join("files");
    let orig_set: BTreeSet<String> = target
        .files
        .iter()
        .map(|name| name.to_lowercase())
        .collect();

    // Never infer absence from a partial or legacy inventory.
    let deletion_enabled = target.complete && orig_set.len() == target.file_count;
    let mut removals = Vec::new();
    if deletion_enabled {
        let walker = WalkDir::new(&ws)
            .max_depth(8)
            .into_iter()
            .filter_entry(|e| {
                if e.depth() > 0 && e.file_type().is_dir() {
                    let name = e.file_name().to_string_lossy();
                    return !should_skip_dir(&name);
                }
                true
            });

        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if meta.len() > MAX_SINGLE_FILE_BYTES {
                continue;
            }
            let Ok(rel) = entry.path().strip_prefix(&ws) else {
                continue;
            };
            let rel_str = rel.display().to_string().replace('\\', "/");
            if !orig_set.contains(&rel_str.to_lowercase()) {
                removals.push(entry.into_path());
            }
        }
    }

    // Check backup availability before touching the workspace.
    for rel in &target.files {
        if !files_root.join(rel).is_file() {
            return Err(WinBeltError::Message(format!("Missing backup: {rel}")));
        }
    }
    if !dry_run {
        for rel in &target.files {
            let dst = ws.join(rel);
            if let Some(parent) = dst.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(files_root.join(rel), dst)?;
        }
        for path in &removals {
            fs::remove_file(path)?;
        }
    }
    let restored_files = target.files.len();
    let removed_new_files = removals.len();
    Ok(RollbackReport {
        snapshot_id: target.id,
        workspace: target.workspace,
        dry_run,
        deletion_enabled,
        restored_files,
        removed_new_files,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_and_rollback_restores_exact_workspace_state() {
        let dir = std::env::temp_dir().join(format!("winbelt_snap_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("main.rs"), "fn main() { println!(\"v1\"); }\n").unwrap();

        let snap = create_snapshot(&dir).unwrap();
        assert_eq!(snap.file_count, 1);

        // Simulate runaway agent modifying main.rs and creating junk.txt
        fs::write(dir.join("main.rs"), "BROKEN").unwrap();
        fs::write(dir.join("junk.txt"), "oops").unwrap();

        let rep = rollback_snapshot(Some(&snap.id), None).unwrap();
        assert_eq!(rep.restored_files, 1);
        assert_eq!(rep.removed_new_files, 1);
        assert_eq!(
            fs::read_to_string(dir.join("main.rs")).unwrap(),
            "fn main() { println!(\"v1\"); }\n"
        );
        assert!(!dir.join("junk.txt").exists());

        let _ = fs::remove_dir_all(&dir);
        let _ = fs::remove_dir_all(snapshots_dir().join(&snap.id));
    }

    fn fixture(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "winbelt-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn over_limit_preserves_every_original_file() {
        let dir = fixture("limit");
        for i in 0..=MAX_SNAPSHOT_FILES {
            fs::write(dir.join(i.to_string()), b"a").unwrap();
        }
        let snap = create_snapshot(&dir).unwrap();
        assert_eq!(snap.file_count, MAX_SNAPSHOT_FILES);
        assert!(!snap.complete);
        let rep = rollback_snapshot(Some(&snap.id), None).unwrap();
        assert!(!rep.deletion_enabled);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), MAX_SNAPSHOT_FILES + 1);
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(snapshots_dir().join(snap.id)).unwrap();
    }

    #[test]
    fn legacy_manifest_only_restores_backups() {
        let dir = fixture("legacy");
        fs::write(dir.join("saved"), "old").unwrap();
        let snap = create_snapshot(&dir).unwrap();
        let mut json = serde_json::to_value(&snap).unwrap();
        json.as_object_mut().unwrap().remove("complete");
        fs::write(dir.join("saved"), "new").unwrap();
        fs::write(dir.join("unknown"), "keep").unwrap();
        let rep = apply_snapshot(serde_json::from_value(json).unwrap(), false).unwrap();
        assert!(!rep.deletion_enabled);
        assert_eq!(fs::read_to_string(dir.join("saved")).unwrap(), "old");
        assert!(dir.join("unknown").exists());
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(snapshots_dir().join(snap.id)).unwrap();
    }

    #[test]
    fn preview_and_missing_backup_leave_workspace_unchanged() {
        let dir = fixture("preview");
        fs::write(dir.join("saved"), "old").unwrap();
        let snap = create_snapshot(&dir).unwrap();
        fs::write(dir.join("saved"), "new").unwrap();
        fs::write(dir.join("extra"), "").unwrap();
        let rep = rollback_with_options(None, Some(&dir), true).unwrap();
        assert!(rep.dry_run);
        assert_eq!((rep.restored_files, rep.removed_new_files), (1, 1));
        fs::remove_file(snapshots_dir().join(&snap.id).join("files/saved")).unwrap();
        assert!(rollback_snapshot(Some(&snap.id), None).is_err());
        assert_eq!(fs::read_to_string(dir.join("saved")).unwrap(), "new");
        assert!(dir.join("extra").exists());
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(snapshots_dir().join(snap.id)).unwrap();
    }

    #[test]
    fn default_scope_never_falls_back_to_another_workspace() {
        let dir = fixture("scope");
        let snap = create_snapshot(&dir).unwrap();
        assert!(rollback_with_options(Some(&snap.id), Some(Path::new(".")), true).is_err());
        if let Ok(report) = rollback_with_options(None, None, true) {
            assert_eq!(
                Path::new(&report.workspace),
                strip_verbatim_prefix(&fs::canonicalize(".").unwrap())
            );
        }
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(snapshots_dir().join(snap.id)).unwrap();
    }

    #[test]
    fn skipped_large_file_survives_if_it_later_shrinks() {
        let dir = fixture("large");
        let path = dir.join("large");
        fs::File::create(&path)
            .unwrap()
            .set_len(MAX_SINGLE_FILE_BYTES + 1)
            .unwrap();
        let snap = create_snapshot(&dir).unwrap();
        fs::write(&path, "small").unwrap();
        assert!(
            !apply_snapshot(snap.clone(), false)
                .unwrap()
                .deletion_enabled
        );
        assert_eq!(fs::read_to_string(path).unwrap(), "small");
        fs::remove_dir_all(dir).unwrap();
        fs::remove_dir_all(snapshots_dir().join(snap.id)).unwrap();
    }
}
