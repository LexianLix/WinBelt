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
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackReport {
    pub snapshot_id: String,
    pub workspace: String,
    pub restored_files: usize,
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
    let ws = fs::canonicalize(workspace)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| workspace.to_path_buf());

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    let id = format!("snap-{now}-{:04x}", nanos & 0xFFFF);

    let snap_root = snapshots_dir().join(&id);
    let files_root = snap_root.join("files");
    fs::create_dir_all(&files_root)?;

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

    for entry in walker.flatten() {
        if files.len() >= MAX_SNAPSHOT_FILES {
            break;
        }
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
        let dst = files_root.join(rel);
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::copy(entry.path(), &dst).is_ok() {
            total_bytes += meta.len();
            files.push(rel.display().to_string().replace('\\', "/"));
        }
    }

    let meta = SnapshotMeta {
        id: id.clone(),
        workspace: ws.display().to_string(),
        created_epoch: now,
        file_count: files.len(),
        total_bytes,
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
    let all = list_snapshots()?;
    let target = if let Some(id) = snapshot_id {
        all.into_iter()
            .find(|s| s.id == id)
            .ok_or_else(|| WinBeltError::Message(format!("Snapshot '{id}' not found")))?
    } else if let Some(ws_raw) = workspace_filter {
        let ws_canon = fs::canonicalize(ws_raw)
            .map(|p| strip_verbatim_prefix(&p))
            .unwrap_or_else(|_| ws_raw.to_path_buf());
        let ws_str = ws_canon.display().to_string();
        all.into_iter()
            .find(|s| s.workspace.eq_ignore_ascii_case(&ws_str))
            .ok_or_else(|| {
                WinBeltError::Message(format!("No snapshots found for workspace '{ws_str}'"))
            })?
    } else {
        all.into_iter()
            .next()
            .ok_or_else(|| WinBeltError::Message("No snapshots available to rollback".into()))?
    };

    let ws = PathBuf::from(&target.workspace);
    let files_root = snapshots_dir().join(&target.id).join("files");
    let orig_set: BTreeSet<String> = target.files.iter().cloned().collect();

    // 1. Remove any newly created files in the workspace that did not exist at snapshot time
    let mut removed_new_files = 0usize;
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
        if !orig_set.contains(&rel_str) && fs::remove_file(entry.path()).is_ok() {
            removed_new_files += 1;
        }
    }

    // 2. Restore every snapshotted file back to original content
    let mut restored_files = 0usize;
    for rel_str in &target.files {
        let src = files_root.join(rel_str.replace('/', "\\"));
        let dst = ws.join(rel_str.replace('/', "\\"));
        if let Some(parent) = dst.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if fs::copy(&src, &dst).is_ok() {
            restored_files += 1;
        }
    }

    Ok(RollbackReport {
        snapshot_id: target.id,
        workspace: target.workspace,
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
}
