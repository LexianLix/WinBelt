use crate::path::strip_verbatim_prefix;
use crate::process::query_process_exe;
use crate::{Result, WinBeltError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::ERROR_MORE_DATA;
use windows::Win32::System::RestartManager::{
    CCH_RM_SESSION_KEY, RM_PROCESS_INFO, RmEndSession, RmGetList, RmRegisterResources,
    RmStartSession,
};
use windows::core::{PCWSTR, PWSTR};

/// Information about a Windows process currently holding a lock on a file or directory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileLockHolder {
    pub pid: u32,
    pub name: String,
    pub app_type: String,
    pub executable: Option<String>,
    pub restartable: bool,
    pub locked_files: Vec<String>,
}

/// Find every process holding an open lock on `target`.
///
/// If `target` is a directory, scans files inside it (up to `max_files`, default 256)
/// so diagnosing locked build directories (`target/`, `node_modules/`, `.git/`) works
/// out of the box without manually locating the exact offending file.
pub fn find_file_locks(target: &Path, max_files: usize) -> Result<Vec<FileLockHolder>> {
    if !target.exists() {
        return Err(WinBeltError::InvalidPath(format!(
            "Path does not exist: {}",
            target.display()
        )));
    }

    let files = collect_target_files(target, max_files.max(1));
    if files.is_empty() {
        return Ok(Vec::new());
    }

    // Batch files in chunks of 64 to keep RmRegisterResources fast and well below session limits.
    let mut holders: BTreeMap<u32, FileLockHolder> = BTreeMap::new();
    for chunk in files.chunks(64) {
        let found = query_rm_chunk(chunk)?;
        for (file_label, info) in found {
            let pid = info.Process.dwProcessId;
            let entry = holders.entry(pid).or_insert_with(|| {
                let name = utf16_z_to_string(&info.strAppName);
                let executable = query_process_exe(pid);
                let display_name = if name.is_empty() {
                    executable
                        .as_deref()
                        .and_then(|p| Path::new(p).file_name())
                        .map(|f| f.to_string_lossy().into_owned())
                        .unwrap_or_else(|| format!("pid-{pid}"))
                } else {
                    name
                };
                FileLockHolder {
                    pid,
                    name: display_name,
                    app_type: format!("{:?}", info.ApplicationType),
                    executable,
                    restartable: info.bRestartable.as_bool(),
                    locked_files: Vec::new(),
                }
            });
            if !file_label.is_empty() && !entry.locked_files.contains(&file_label) {
                entry.locked_files.push(file_label);
            }
        }
    }

    Ok(holders.into_values().collect())
}

fn collect_target_files(target: &Path, max_files: usize) -> Vec<PathBuf> {
    let resolved = std::fs::canonicalize(target)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| target.to_path_buf());

    if resolved.is_file() {
        return vec![resolved];
    }

    let mut files = Vec::new();
    let mut stack = vec![resolved];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                files.push(path);
                if files.len() >= max_files {
                    return files;
                }
            } else if path.is_dir() {
                stack.push(path);
            }
        }
    }
    files
}

fn query_rm_chunk(paths: &[PathBuf]) -> Result<Vec<(String, RM_PROCESS_INFO)>> {
    let mut session: u32 = 0;
    let mut session_key = [0u16; (CCH_RM_SESSION_KEY + 1) as usize];

    unsafe {
        let err = RmStartSession(&mut session, Some(0), PWSTR(session_key.as_mut_ptr()));
        if err.0 != 0 {
            return Err(WinBeltError::Win32 {
                op: "RmStartSession",
                message: format!("error code {}", err.0),
            });
        }
    }

    struct SessionGuard(u32);
    impl Drop for SessionGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RmEndSession(self.0);
            }
        }
    }
    let _guard = SessionGuard(session);

    // If a single file, register directly; if multiple files, we can query collectively
    // first (fast path — 0 locks returns immediately!) and only narrow down per-file when locks exist.
    let collective = run_rm_query(session, paths)?;
    if collective.is_empty() || paths.len() == 1 {
        let label = paths
            .first()
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        return Ok(collective
            .into_iter()
            .map(|info| (label.clone(), info))
            .collect());
    }

    // Locks exist in this chunk: attribute exact filenames when chunk is small enough.
    let mut attributed = Vec::new();
    for p in paths {
        let mut sub_session: u32 = 0;
        let mut sub_key = [0u16; (CCH_RM_SESSION_KEY + 1) as usize];
        let started = unsafe {
            RmStartSession(&mut sub_session, Some(0), PWSTR(sub_key.as_mut_ptr())).0 == 0
        };
        if !started {
            continue;
        }
        let _sub_guard = SessionGuard(sub_session);
        if let Ok(infos) = run_rm_query(sub_session, std::slice::from_ref(p)) {
            let label = p.display().to_string();
            for info in infos {
                attributed.push((label.clone(), info));
            }
        }
    }

    if attributed.is_empty() {
        let fallback_label = paths
            .first()
            .and_then(|p| p.parent())
            .map(|p| p.display().to_string())
            .unwrap_or_default();
        return Ok(collective
            .into_iter()
            .map(|info| (fallback_label.clone(), info))
            .collect());
    }

    Ok(attributed)
}

fn run_rm_query(session: u32, paths: &[PathBuf]) -> Result<Vec<RM_PROCESS_INFO>> {
    let wide_storage: Vec<Vec<u16>> = paths.iter().map(|p| to_wide_null(p.as_os_str())).collect();
    let ptrs: Vec<PCWSTR> = wide_storage.iter().map(|w| PCWSTR(w.as_ptr())).collect();

    unsafe {
        let reg_err = RmRegisterResources(session, Some(&ptrs), None, None);
        if reg_err.0 != 0 {
            return Err(WinBeltError::Win32 {
                op: "RmRegisterResources",
                message: format!("error code {}", reg_err.0),
            });
        }

        let mut needed: u32 = 0;
        let mut count: u32 = 0;
        let mut reboot_reasons: u32 = 0;

        let first = RmGetList(session, &mut needed, &mut count, None, &mut reboot_reasons);

        if first.0 == 0 && needed == 0 {
            return Ok(Vec::new());
        }
        if first != ERROR_MORE_DATA && first.0 != 0 {
            return Err(WinBeltError::Win32 {
                op: "RmGetList(probe)",
                message: format!("error code {}", first.0),
            });
        }

        let mut buf = vec![RM_PROCESS_INFO::default(); (needed as usize).max(4)];
        count = buf.len() as u32;
        let second = RmGetList(
            session,
            &mut needed,
            &mut count,
            Some(buf.as_mut_ptr()),
            &mut reboot_reasons,
        );
        if second.0 != 0 && second != ERROR_MORE_DATA {
            return Err(WinBeltError::Win32 {
                op: "RmGetList(fetch)",
                message: format!("error code {}", second.0),
            });
        }
        buf.truncate(count as usize);
        Ok(buf)
    }
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn utf16_z_to_string(slice: &[u16]) -> String {
    let len = slice.iter().position(|&c| c == 0).unwrap_or(slice.len());
    String::from_utf16_lossy(&slice[..len])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn detects_self_lock_on_open_file() {
        let dir = std::env::temp_dir().join(format!("winbelt_lock_test_{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let file_path = dir.join("locked.tmp");

        // Hold an exclusive lock in the current process
        let mut handle = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .share_mode(0)
            .open(&file_path)
            .expect("create test lock file");
        writeln!(handle, "locked").unwrap();

        let holders = find_file_locks(&file_path, 16).expect("find_file_locks");
        let my_pid = std::process::id();
        assert!(
            holders.iter().any(|h| h.pid == my_pid),
            "expected current pid {my_pid} in lock holders, got {holders:?}"
        );

        drop(handle);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
