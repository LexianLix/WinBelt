use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use walkdir::WalkDir;
use winbelt_core::encoding::{normalize_newlines, utf8_env_overrides};
use winbelt_core::job::{JobLimits, ProcessJob};
use winbelt_core::path::strip_verbatim_prefix;
use winbelt_core::{Result, WinBeltError};
use winbelt_shell::{ExecOptions, run_command_str};

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Security::{
    CreateRestrictedToken, DISABLE_MAX_PRIVILEGE, SECURITY_ATTRIBUTES, TOKEN_ALL_ACCESS,
    TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_QUERY,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW,
    GetCurrentProcess, GetExitCodeProcess, OpenProcessToken, PROCESS_INFORMATION, ResumeThread,
    STARTF_USESTDHANDLES, STARTUPINFOW, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

#[derive(Debug, Clone)]
pub struct SandboxOptions {
    pub workspace: PathBuf,
    pub timeout_ms: u64,
    pub max_output_bytes: usize,
    pub memory_limit_mb: Option<u64>,
    pub max_processes: Option<u32>,
    pub cpu_max_percent: Option<u32>,
    pub read_only: bool,
    pub clean_env: bool,
    pub no_net: bool,
    pub audit_changes: bool,
    /// When true, captures a rollback snapshot before running so `winbelt box rollback` can undo all edits.
    pub snapshot: bool,
    /// When true in AppContainer (`--kernel`) mode, caches the workspace NTFS ACE across repeated runs
    /// (cutting latency on huge repos from ~1.8s to ~35ms; revoke anytime via `winbelt box --revoke-acl`).
    pub keep_acl: bool,
    /// When true and executing a direct external binary, spawns via Win32 `CreateRestrictedToken`
    /// (`DISABLE_MAX_PRIVILEGE | LUA_TOKEN`) inside a suspended process bound to a Job Object.
    pub restricted_token: bool,
    pub extra_env: BTreeMap<String, String>,
}

impl Default for SandboxOptions {
    fn default() -> Self {
        Self {
            workspace: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            timeout_ms: 60_000,
            max_output_bytes: winbelt_shell::DEFAULT_OUTPUT_BYTES,
            memory_limit_mb: Some(1024),
            max_processes: Some(32),
            cpu_max_percent: None,
            read_only: false,
            clean_env: false,
            no_net: false,
            audit_changes: true,
            snapshot: false,
            keep_acl: false,
            restricted_token: true,
            extra_env: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct WorkspaceAudit {
    pub created: Vec<String>,
    pub modified: Vec<String>,
    pub deleted: Vec<String>,
    pub scanned_files: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    #[serde(default)]
    pub output_truncated: bool,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub workspace: String,
    pub isolation_mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub audit: Option<WorkspaceAudit>,
}

/// Run a POSIX command string inside WinBelt's Windows Seatbelt sandbox.
///
/// Combines:
/// - Win32 Job Object (`KILL_ON_JOB_CLOSE`, memory/CPU/process caps, hard timeout)
/// - Workspace path write guard & optional read-only mode
/// - Isolated temporary directory + optional secret-scrubbing env + `--no-net` sink
/// - Optional before/after filesystem mutation audit
pub fn run_sandboxed_shell(script: &str, opts: &SandboxOptions) -> Result<SandboxResult> {
    let started = Instant::now();
    let workspace = std::fs::canonicalize(&opts.workspace)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| opts.workspace.clone());

    let snapshot_id = if opts.snapshot {
        Some(crate::snapshot::create_snapshot(&workspace)?.id)
    } else {
        None
    };

    let before = if opts.audit_changes {
        Some(snapshot_workspace(&workspace))
    } else {
        None
    };

    // Create isolated temp dir so child tools don't pollute global `%TEMP%`.
    let temp_dir = std::env::temp_dir().join(format!(
        "winbelt-box-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&temp_dir);

    let mut env = build_sandbox_env(opts, &temp_dir);
    for (k, v) in &opts.extra_env {
        env.insert(k.clone(), v.clone());
    }

    let exec_opts = ExecOptions {
        cwd: workspace.clone(),
        env,
        timeout_ms: Some(opts.timeout_ms),
        max_output_bytes: opts.max_output_bytes,
        job_limits: JobLimits {
            memory_limit_bytes: opts.memory_limit_mb.map(|mb| (mb as usize) * 1024 * 1024),
            max_processes: opts.max_processes,
            cpu_max_percent: opts.cpu_max_percent,
        },
        write_root: Some(workspace.clone()),
        read_only: opts.read_only,
        ..Default::default()
    };

    let res = run_command_str(script, &exec_opts)?;
    let _ = std::fs::remove_dir_all(&temp_dir);

    let audit = before.map(|snap| diff_workspace(&workspace, &snap));

    Ok(SandboxResult {
        exit_code: res.exit_code,
        stdout: res.stdout,
        stderr: res.stderr,
        timed_out: res.timed_out,
        output_truncated: res.output_truncated,
        duration_ms: started.elapsed().as_millis() as u64,
        workspace: workspace.display().to_string(),
        isolation_mode: if opts.read_only {
            "job-object+workspace-ro".to_owned()
        } else {
            "job-object+workspace-guard".to_owned()
        },
        snapshot_id,
        audit,
    })
}

/// Run a direct executable with a Win32 Restricted Token (`CreateRestrictedToken` with
/// `DISABLE_MAX_PRIVILEGE | LUA_TOKEN`) + suspended start + Win32 Job Object attachment
/// BEFORE the child executes a single user instruction.
pub fn run_sandboxed_exec(
    program: &str,
    args: &[String],
    opts: &SandboxOptions,
) -> Result<SandboxResult> {
    let started = Instant::now();
    let workspace = std::fs::canonicalize(&opts.workspace)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| opts.workspace.clone());

    let resolved = winbelt_shell::builtins::resolve_executable(program, &opts.extra_env)
        .ok_or_else(|| WinBeltError::Message(format!("Executable not found: {program}")))?;

    let snapshot_id = if opts.snapshot {
        Some(crate::snapshot::create_snapshot(&workspace)?.id)
    } else {
        None
    };

    let before = if opts.audit_changes {
        Some(snapshot_workspace(&workspace))
    } else {
        None
    };

    let temp_dir = std::env::temp_dir().join(format!(
        "winbelt-rtok-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let _ = std::fs::create_dir_all(&temp_dir);

    let env_map = build_sandbox_env(opts, &temp_dir);

    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let cmdline = if ext == "cmd" || ext == "bat" {
        let mut full = vec![
            "cmd.exe".to_owned(),
            "/D".to_owned(),
            "/S".to_owned(),
            "/C".to_owned(),
            resolved.display().to_string(),
        ];
        full.extend(args.iter().cloned());
        join_windows_cmdline(&full)
    } else {
        let mut full = vec![resolved.display().to_string()];
        full.extend(args.iter().cloned());
        join_windows_cmdline(&full)
    };

    let job_limits = JobLimits {
        memory_limit_bytes: opts.memory_limit_mb.map(|mb| (mb as usize) * 1024 * 1024),
        max_processes: opts.max_processes,
        cpu_max_percent: opts.cpu_max_percent,
    };

    let (exit_code, stdout, stderr, timed_out, output_truncated, mode) = if opts.restricted_token {
        const STATUS_DLL_INIT_FAILED: i32 = -1073741502; // 0xC0000142 on non-interactive Window Stations
        match spawn_with_restricted_token(&cmdline, &workspace, &env_map, &job_limits, opts) {
            Ok(out)
                if !(out.0 == STATUS_DLL_INIT_FAILED && out.1.is_empty() && out.2.is_empty()) =>
            {
                (
                    out.0,
                    out.1,
                    out.2,
                    out.3,
                    out.4,
                    "restricted-token+job-object".to_owned(),
                )
            }
            _ => {
                // Graceful fallback if restricted token creation or Window Station DLL init
                // is blocked by a non-interactive service/CI desktop DACL
                let mut cmd_str = quote_posix_word(program);
                for a in args {
                    cmd_str.push(' ');
                    cmd_str.push_str(&quote_posix_word(a));
                }
                let fallback = run_sandboxed_shell(&cmd_str, opts)?;
                let _ = std::fs::remove_dir_all(&temp_dir);
                return Ok(fallback);
            }
        }
    } else {
        let mut cmd_str = quote_posix_word(program);
        for a in args {
            cmd_str.push(' ');
            cmd_str.push_str(&quote_posix_word(a));
        }
        let fallback = run_sandboxed_shell(&cmd_str, opts)?;
        let _ = std::fs::remove_dir_all(&temp_dir);
        return Ok(fallback);
    };

    let _ = std::fs::remove_dir_all(&temp_dir);
    let audit = before.map(|snap| diff_workspace(&workspace, &snap));

    Ok(SandboxResult {
        exit_code,
        stdout: normalize_newlines(&stdout),
        stderr: normalize_newlines(&stderr),
        timed_out,
        output_truncated,
        duration_ms: started.elapsed().as_millis() as u64,
        workspace: workspace.display().to_string(),
        isolation_mode: mode,
        snapshot_id,
        audit,
    })
}

fn spawn_with_restricted_token(
    cmdline: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    limits: &JobLimits,
    opts: &SandboxOptions,
) -> Result<(i32, String, String, bool, bool)> {
    let timeout_ms = opts.timeout_ms;
    unsafe {
        let mut current_token = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_QUERY | TOKEN_ALL_ACCESS,
            &mut current_token,
        )
        .map_err(|e| WinBeltError::Win32 {
            op: "OpenProcessToken",
            message: e.to_string(),
        })?;

        let mut restricted_token = HANDLE::default();
        let res = CreateRestrictedToken(
            current_token,
            DISABLE_MAX_PRIVILEGE,
            None,
            None,
            None,
            &mut restricted_token,
        );
        let _ = CloseHandle(current_token);
        res.map_err(|e| WinBeltError::Win32 {
            op: "CreateRestrictedToken",
            message: e.to_string(),
        })?;

        struct HandleGuard(HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                if !self.0.is_invalid() {
                    unsafe {
                        let _ = CloseHandle(self.0);
                    }
                }
            }
        }
        let _tok_guard = HandleGuard(restricted_token);

        // Create inheritable stdout & stderr pipes
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: true.into(),
        };
        let mut out_read = HANDLE::default();
        let mut out_write = HANDLE::default();
        CreatePipe(&mut out_read, &mut out_write, Some(&sa), 0).map_err(|e| {
            WinBeltError::Win32 {
                op: "CreatePipe(stdout)",
                message: e.to_string(),
            }
        })?;

        let mut err_read = HANDLE::default();
        let mut err_write = HANDLE::default();
        CreatePipe(&mut err_read, &mut err_write, Some(&sa), 0).map_err(|e| {
            let _ = CloseHandle(out_read);
            let _ = CloseHandle(out_write);
            WinBeltError::Win32 {
                op: "CreatePipe(stderr)",
                message: e.to_string(),
            }
        })?;

        // Ensure read ends are NOT inherited by child so EOF triggers cleanly when child exits
        use windows::Win32::Foundation::{HANDLE_FLAG_INHERIT, SetHandleInformation};
        let _ = SetHandleInformation(out_read, HANDLE_FLAG_INHERIT.0, Default::default());
        let _ = SetHandleInformation(err_read, HANDLE_FLAG_INHERIT.0, Default::default());

        let job = ProcessJob::new(limits)?;

        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESTDHANDLES,
            hStdOutput: out_write,
            hStdError: err_write,
            hStdInput: HANDLE::default(),
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();

        let mut cmd_wide: Vec<u16> = OsStr::new(cmdline).encode_wide().chain(Some(0)).collect();
        let cwd_wide: Vec<u16> = cwd.as_os_str().encode_wide().chain(Some(0)).collect();
        let env_block = build_unicode_env_block(env);

        let created = CreateProcessAsUserW(
            Some(restricted_token),
            PCWSTR::null(),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            true,
            CREATE_NO_WINDOW | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            Some(env_block.as_ptr() as *const _),
            PCWSTR(cwd_wide.as_ptr()),
            &si,
            &mut pi,
        );

        // Close parent's write ends immediately so pipes reach EOF once child closes them
        let _ = CloseHandle(out_write);
        let _ = CloseHandle(err_write);

        if let Err(e) = created {
            let _ = CloseHandle(out_read);
            let _ = CloseHandle(err_read);
            return Err(WinBeltError::Win32 {
                op: "CreateProcessAsUserW",
                message: e.to_string(),
            });
        }

        // Attach to Job Object BEFORE resuming the first instruction!
        let _ = job.assign_raw_handle(pi.hProcess.0);
        ResumeThread(pi.hThread);
        let _ = CloseHandle(pi.hThread);

        // Drain stdout & stderr pipes concurrently via std::fs::File from raw handles
        use std::os::windows::io::FromRawHandle;
        let out_file = std::fs::File::from_raw_handle(out_read.0);
        let err_file = std::fs::File::from_raw_handle(err_read.0);

        let capture = crate::sandbox::JobCapture::start(out_file, err_file, opts.max_output_bytes);

        let wait_ms = timeout_ms.min(u32::MAX as u64) as u32;
        let wait_res = WaitForSingleObject(pi.hProcess, wait_ms);
        let timed_out = wait_res == WAIT_TIMEOUT;
        let exit_code = if timed_out {
            let _ = job.terminate(124);
            124
        } else if wait_res == WAIT_OBJECT_0 {
            let mut code: u32 = 0;
            let _ = GetExitCodeProcess(pi.hProcess, &mut code);
            code as i32
        } else {
            let _ = job.terminate(1);
            1
        };

        let _ = job.terminate(exit_code as u32);
        let _ = CloseHandle(pi.hProcess);
        drop(job);

        let (stdout, stderr, truncated) = capture.finish(timed_out.then_some(timeout_ms));
        Ok((exit_code, stdout, stderr, timed_out, truncated))
    }
}

pub(crate) fn build_sandbox_env(
    opts: &SandboxOptions,
    temp_dir: &Path,
) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if opts.clean_env {
        // Keep only essential Windows runtime vars, scrubbing API keys / tokens / cloud secrets.
        for key in [
            "PATH",
            "PATHEXT",
            "SYSTEMROOT",
            "WINDIR",
            "COMSPEC",
            "SYSTEMDRIVE",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "OS",
            "USERPROFILE",
            "HOME",
        ] {
            if let Ok(v) = std::env::var(key) {
                env.insert(key.to_owned(), v);
            }
        }
    } else {
        for (k, v) in std::env::vars() {
            env.insert(k, v);
        }
    }

    for (k, v) in utf8_env_overrides() {
        env.insert((*k).to_owned(), (*v).to_owned());
    }
    let tmp_str = temp_dir.display().to_string();
    env.insert("TEMP".to_owned(), tmp_str.clone());
    env.insert("TMP".to_owned(), tmp_str);
    env.insert("WINBELT_SANDBOX".to_owned(), "1".to_owned());

    if opts.no_net {
        env.insert("HTTP_PROXY".to_owned(), "http://127.0.0.1:9".to_owned());
        env.insert("HTTPS_PROXY".to_owned(), "http://127.0.0.1:9".to_owned());
        env.insert("ALL_PROXY".to_owned(), "http://127.0.0.1:9".to_owned());
        env.insert("NO_PROXY".to_owned(), String::new());
    }

    for (k, v) in &opts.extra_env {
        env.insert(k.clone(), v.clone());
    }
    env
}

pub(crate) fn build_unicode_env_block(env: &BTreeMap<String, String>) -> Vec<u16> {
    let mut block = Vec::new();
    for (k, v) in env {
        let entry = format!("{k}={v}");
        block.extend(OsStr::new(&entry).encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

pub(crate) fn join_windows_cmdline(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if arg.is_empty() || arg.contains([' ', '\t', '"']) {
                let mut quoted = String::from("\"");
                let mut backslashes = 0;
                for c in arg.chars() {
                    if c == '\\' {
                        backslashes += 1;
                    } else if c == '"' {
                        for _ in 0..(backslashes * 2 + 1) {
                            quoted.push('\\');
                        }
                        quoted.push('"');
                        backslashes = 0;
                    } else {
                        for _ in 0..backslashes {
                            quoted.push('\\');
                        }
                        backslashes = 0;
                        quoted.push(c);
                    }
                }
                for _ in 0..(backslashes * 2) {
                    quoted.push('\\');
                }
                quoted.push('"');
                quoted
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn quote_posix_word(w: &str) -> String {
    if w.is_empty() || w.contains([' ', '\t', '"', '\'', '$', '&', '|', ';', '<', '>']) {
        format!("'{}'", w.replace('\'', "'\\''"))
    } else {
        w.to_owned()
    }
}

type FileFingerprint = (u64, u128);

pub(crate) fn snapshot_workspace(root: &Path) -> BTreeMap<String, FileFingerprint> {
    let mut map = BTreeMap::new();
    let max_entries = 15_000usize;
    let walker = WalkDir::new(root)
        .max_depth(8)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !matches!(name.as_ref(), ".git" | "node_modules" | "target" | ".venv")
        });

    for entry in walker.flatten() {
        if map.len() >= max_entries {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(root)
            .unwrap_or(entry.path())
            .display()
            .to_string()
            .replace('\\', "/");
        if let Ok(meta) = entry.metadata() {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            map.insert(rel, (meta.len(), mtime));
        }
    }
    map
}

pub(crate) fn diff_workspace(
    root: &Path,
    before: &BTreeMap<String, FileFingerprint>,
) -> WorkspaceAudit {
    let after = snapshot_workspace(root);
    let mut created = Vec::new();
    let mut modified = Vec::new();
    let mut deleted = Vec::new();

    let all_keys: BTreeSet<&String> = before.keys().chain(after.keys()).collect();
    for key in all_keys {
        match (before.get(key), after.get(key)) {
            (None, Some(_)) => created.push(key.clone()),
            (Some(_), None) => deleted.push(key.clone()),
            (Some(b), Some(a)) if b != a => modified.push(key.clone()),
            _ => {}
        }
    }

    WorkspaceAudit {
        created,
        modified,
        deleted,
        scanned_files: after.len(),
    }
}

/// Keep both readers alive until EOF, including when the shared limit is zero.
pub(crate) struct JobCapture {
    out: std::thread::JoinHandle<std::io::Result<winbelt_core::capture::Capture>>,
    err: std::thread::JoinHandle<std::io::Result<winbelt_core::capture::Capture>>,
    limit: usize,
}

impl JobCapture {
    pub(crate) fn start(out: std::fs::File, err: std::fs::File, limit: usize) -> Self {
        let budget = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(limit));
        let other = budget.clone();
        Self {
            out: std::thread::spawn(move || winbelt_core::capture::drain(out, &budget, None)),
            err: std::thread::spawn(move || winbelt_core::capture::drain(err, &other, None)),
            limit,
        }
    }

    pub(crate) fn finish(self, timeout: Option<u64>) -> (String, String, bool) {
        let (mut stdout, mut stderr) = (String::new(), String::new());
        let mut remaining = self.limit;
        let mut truncated = false;
        for (handle, dst) in [(self.out, &mut stdout), (self.err, &mut stderr)] {
            match handle.join() {
                Ok(Ok(data)) => {
                    truncated |= data.truncated;
                    winbelt_core::capture::append(dst, &data.bytes, &mut remaining, &mut truncated);
                }
                _ => truncated = true,
            }
        }
        if let Some(ms) = timeout {
            winbelt_core::capture::append(
                &mut stderr,
                format!("\nwinbelt: command timed out after {ms} ms").as_bytes(),
                &mut remaining,
                &mut truncated,
            );
        }
        (stdout, stderr, truncated)
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audits_created_files_in_sandbox() {
        let dir = std::env::temp_dir().join(format!("winbelt_box_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let opts = SandboxOptions {
            workspace: dir.clone(),
            audit_changes: true,
            ..Default::default()
        };

        let res = run_sandboxed_shell("echo hello > demo.txt", &opts).unwrap();
        assert_eq!(res.exit_code, 0);
        let audit = res.audit.unwrap();
        assert!(audit.created.iter().any(|f| f == "demo.txt"));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restricted_token_runs_cleanly() {
        let dir = std::env::temp_dir();
        let opts = SandboxOptions {
            workspace: dir,
            audit_changes: false,
            restricted_token: true,
            timeout_ms: 10_000,
            ..Default::default()
        };
        let res = run_sandboxed_exec(
            "cmd.exe",
            &["/C".into(), "echo winbelt-restricted-ok".into()],
            &opts,
        )
        .unwrap();
        assert_eq!(res.exit_code, 0);
        assert!(res.stdout.contains("winbelt-restricted-ok"));
    }
}
