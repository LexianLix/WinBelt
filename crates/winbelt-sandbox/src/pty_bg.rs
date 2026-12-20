use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::ffi::{OsStr, c_void};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::FromRawHandle;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use winbelt_core::encoding::{decode_windows_bytes, utf8_env_overrides};
use winbelt_core::job::{JobLimits, ProcessJob};
use winbelt_core::process::{kill_process_tree, list_ports, list_processes};
use winbelt_core::{Result, WinBeltError};
use winbelt_shell::builtins::resolve_executable;

use crate::sandbox::{build_unicode_env_block, join_windows_cmdline};

use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{PIPE_ACCESS_INBOUND, ReadFile, WriteFile};
use windows::Win32::System::Console::{COORD, ClosePseudoConsole, CreatePseudoConsole, HPCON};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, CreatePipe, DisconnectNamedPipe, PIPE_READMODE_BYTE,
    PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    CreateProcessW, DETACHED_PROCESS, DeleteProcThreadAttributeList, EXTENDED_STARTUPINFO_PRESENT,
    GetExitCodeProcess, INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, PROCESS_INFORMATION, ResumeThread, STARTUPINFOEXW,
    STARTUPINFOW, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BgSessionMeta {
    pub id: String,
    pub supervisor_pid: u32,
    pub child_pid: u32,
    pub command: Vec<String>,
    pub cwd: String,
    pub started_epoch: u64,
    pub status: String, // "running" | "exited" | "stopped"
    pub exit_code: Option<i32>,
    pub log_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BgSessionStatus {
    pub id: String,
    pub supervisor_pid: u32,
    pub child_pid: u32,
    pub alive: bool,
    pub status: String,
    pub exit_code: Option<i32>,
    pub command: String,
    pub cwd: String,
    pub uptime_secs: u64,
    pub listening_ports: Vec<u16>,
    pub log_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BgStartResult {
    pub id: String,
    pub ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub readiness_error: Option<String>,
    pub alive: bool,
    pub supervisor_pid: u32,
    pub child_pid: u32,
    pub waited_ms: u64,
    pub log_path: String,
    pub recent_logs: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BgLogsResult {
    pub id: String,
    pub alive: bool,
    pub log_path: String,
    pub lines: usize,
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct BgStartOptions {
    pub id: Option<String>,
    pub cwd: PathBuf,
    pub command: Vec<String>,
    pub wait_port: Option<u16>,
    pub wait_regex: Option<String>,
    pub wait_timeout_ms: u64,
}

pub fn bg_state_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("winbelt").join("bg");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn meta_path(id: &str) -> PathBuf {
    bg_state_dir().join(format!("{id}.json"))
}

fn log_path(id: &str) -> PathBuf {
    bg_state_dir().join(format!("{id}.log"))
}

pub fn input_pipe_name(id: &str) -> String {
    format!(r"\\.\pipe\winbelt-bg-{}", sanitize_id(id))
}

/// Send interactive input (text, newline, or control sequences like `\x03` Ctrl-C)
/// directly to a running ConPTY session via its Windows Named Pipe.
pub fn bg_send(id: &str, input: &str, append_enter: bool) -> Result<usize> {
    let mpath = meta_path(id);
    let meta = read_meta(&mpath)
        .map_err(|_| WinBeltError::Message(format!("Background session '{id}' not found")))?;
    if !is_pid_alive(meta.child_pid) && !is_pid_alive(meta.supervisor_pid) {
        return Err(WinBeltError::Message(format!(
            "Background session '{id}' is not running"
        )));
    }

    let mut payload = unescape_pty_input(input);
    if append_enter {
        payload.push_str("\r\n");
    }

    let pipe_path = input_pipe_name(id);
    let mut pipe = OpenOptions::new()
        .write(true)
        .open(&pipe_path)
        .map_err(|e| {
            WinBeltError::Message(format!(
                "Failed to connect to ConPTY input pipe '{pipe_path}': {e}"
            ))
        })?;
    pipe.write_all(payload.as_bytes())?;
    pipe.flush()?;
    Ok(payload.len())
}

fn unescape_pty_input(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('x') => {
                    let h1 = chars.next();
                    let h2 = chars.next();
                    if let (Some(a), Some(b)) = (h1, h2) {
                        let hex = format!("{a}{b}");
                        if let Ok(byte) = u8::from_str_radix(&hex, 16) {
                            out.push(byte as char);
                            continue;
                        }
                    }
                    out.push_str("\\x");
                }
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn sanitize_id(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() {
        format!("bg-{}", now_epoch_millis())
    } else {
        cleaned
    }
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn now_epoch_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

/// Strip VT100/ANSI escape sequences (CSI, OSC, control codes) for clean LLM log reading.
pub fn strip_ansi(input: &str) -> String {
    let csi = Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").unwrap();
    let osc = Regex::new(r"\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)").unwrap();
    let other = Regex::new(r"\x1b[@-Z\\-_]").unwrap();
    let s1 = osc.replace_all(input, "");
    let s2 = csi.replace_all(&s1, "");
    let s3 = other.replace_all(&s2, "");
    s3.replace("\r\n", "\n").replace('\r', "\n")
}

/// Spawn a ConPTY-supervised background service via the hidden `winbelt __bg-host` entrypoint.
pub fn bg_start(opts: &BgStartOptions) -> Result<BgStartResult> {
    if opts.command.is_empty() {
        return Err(WinBeltError::Message(
            "bg start: command cannot be empty".into(),
        ));
    }

    let id = opts
        .id
        .as_deref()
        .map(sanitize_id)
        .unwrap_or_else(|| format!("bg-{}", now_epoch_millis() % 1_000_000));

    let mpath = meta_path(&id);
    let lpath = log_path(&id);

    // If an existing session with the same id is still alive, refuse to clobber silently.
    if let Ok(existing) = read_meta(&mpath)
        && is_pid_alive(existing.supervisor_pid)
    {
        return Err(WinBeltError::Message(format!(
            "Background session '{id}' is already running (PID {}). Stop it first with `winbelt bg stop {id}`.",
            existing.child_pid
        )));
    }

    let wait_re = match &opts.wait_regex {
        Some(pat) => Some(
            Regex::new(pat)
                .map_err(|e| WinBeltError::Message(format!("Invalid --wait-regex: {e}")))?,
        ),
        None => None,
    };

    let _ = fs::remove_file(&mpath);
    let _ = fs::write(&lpath, "");

    let self_exe = std::env::current_exe()?;
    let mut host_argv = vec![
        self_exe.display().to_string(),
        "__bg-host".to_owned(),
        "--id".to_owned(),
        id.clone(),
        "--cwd".to_owned(),
        opts.cwd.display().to_string(),
        "--".to_owned(),
    ];
    host_argv.extend(opts.command.iter().cloned());
    let host_cmdline = join_windows_cmdline(&host_argv);

    // Spawn supervisor via Win32 CreateProcessW with `bInheritHandles = FALSE` so it NEVER
    // inherits parent stdout/stderr pipes (preventing callers like `Command::output()` or MCP from blocking!).
    let supervisor_pid = unsafe {
        let si = STARTUPINFOW {
            cb: size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        let mut cmd_wide = to_wide_null(OsStr::new(&host_cmdline));
        let cwd_wide = to_wide_null(opts.cwd.as_os_str());
        CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP,
            None,
            PCWSTR(cwd_wide.as_ptr()),
            &si,
            &mut pi,
        )
        .map_err(|e| WinBeltError::Win32 {
            op: "CreateProcessW(__bg-host)",
            message: e.to_string(),
        })?;
        let pid = pi.dwProcessId;
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        pid
    };

    let started = Instant::now();
    let deadline = started + Duration::from_millis(opts.wait_timeout_ms.max(200));
    let mut ready = false;
    let mut port_ok = opts.wait_port.is_none();
    let mut regex_ok = wait_re.is_none();

    // Wait briefly for supervisor to write metadata & optionally for port/regex readiness
    let mut meta: Option<BgSessionMeta> = None;
    loop {
        if let Ok(m) = read_meta(&mpath) {
            meta = Some(m);
        }

        if let Some(ref m) = meta {
            let alive = is_pid_alive(m.child_pid);
            port_ok = opts
                .wait_port
                .is_none_or(|port| session_listens_on(m.child_pid, port));
            regex_ok = match &wait_re {
                Some(re) => {
                    let raw = fs::read(&lpath).unwrap_or_default();
                    let clean = strip_ansi(&decode_windows_bytes(&raw));
                    re.is_match(&clean)
                }
                None => true,
            };

            if alive
                && port_ok
                && regex_ok
                && (opts.wait_port.is_some()
                    || wait_re.is_some()
                    || started.elapsed() >= Duration::from_millis(180))
            {
                ready = true;
                break;
            }
            if !alive && (m.status != "running" || !is_pid_alive(supervisor_pid)) {
                break;
            }
        } else if !is_pid_alive(supervisor_pid) {
            break;
        }

        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(80));
    }

    let raw_log = fs::read(&lpath).unwrap_or_default();
    let clean_log = strip_ansi(&decode_windows_bytes(&raw_log));
    let tail_lines: Vec<&str> = clean_log.lines().collect();
    let recent_start = tail_lines.len().saturating_sub(30);
    let recent_logs = tail_lines[recent_start..].join("\n");

    let child_pid = meta.as_ref().map(|m| m.child_pid).unwrap_or(0);
    let alive = (child_pid != 0 && is_pid_alive(child_pid)) || is_pid_alive(supervisor_pid);

    let readiness_error = (!ready).then(|| {
        if meta.is_none() {
            "No startup metadata from the ConPTY supervisor".to_owned()
        } else if !is_pid_alive(child_pid) {
            format!("Child {child_pid} exited before readiness")
        } else {
            format!("Readiness timeout: TCP port {:?} matched={port_ok}, log pattern matched={regex_ok}", opts.wait_port)
        }
    });
    Ok(BgStartResult {
        readiness_error,
        id,
        ready,
        alive,
        supervisor_pid,
        child_pid,
        waited_ms: started.elapsed().as_millis() as u64,
        log_path: lpath.display().to_string(),
        recent_logs,
    })
}

/// Hidden ConPTY supervisor entrypoint invoked as `winbelt __bg-host`.
/// Owns the Win32 PseudoConsole (`CreatePseudoConsole`) + `ProcessJob` (`KILL_ON_JOB_CLOSE`).
pub fn run_bg_host(id: &str, cwd: &Path, command: &[String]) -> Result<i32> {
    if command.is_empty() {
        return Ok(1);
    }

    let mpath = meta_path(id);
    let lpath = log_path(id);

    let program = &command[0];
    let args = &command[1..];
    let empty_env = BTreeMap::new();
    let resolved = resolve_executable(program, &empty_env);

    let cmdline = match resolved {
        Some(ref exe) => {
            let ext = exe
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "cmd" || ext == "bat" {
                let mut full = vec![
                    "cmd.exe".to_owned(),
                    "/D".to_owned(),
                    "/S".to_owned(),
                    "/C".to_owned(),
                    exe.display().to_string(),
                ];
                full.extend(args.iter().cloned());
                join_windows_cmdline(&full)
            } else {
                let mut full = vec![exe.display().to_string()];
                full.extend(args.iter().cloned());
                join_windows_cmdline(&full)
            }
        }
        None => {
            // Fall back to cmd /C for shell expressions or unexpanded commands
            let mut full = vec!["cmd.exe".to_owned(), "/D".to_owned(), "/C".to_owned()];
            full.extend(command.iter().cloned());
            join_windows_cmdline(&full)
        }
    };

    let mut env_map: BTreeMap<String, String> = std::env::vars().collect();
    for (k, v) in utf8_env_overrides() {
        env_map.insert((*k).to_owned(), (*v).to_owned());
    }
    env_map.insert("FORCE_COLOR".to_owned(), "0".to_owned());
    env_map.insert("NO_COLOR".to_owned(), "1".to_owned());

    unsafe {
        // Create ConPTY pipes: (in_read -> PTY -> out_write)
        let mut pty_in_read = HANDLE::default();
        let mut pty_in_write = HANDLE::default();
        CreatePipe(&mut pty_in_read, &mut pty_in_write, None, 0).map_err(|e| {
            WinBeltError::Win32 {
                op: "CreatePipe(pty_in)",
                message: e.to_string(),
            }
        })?;

        let mut pty_out_read = HANDLE::default();
        let mut pty_out_write = HANDLE::default();
        CreatePipe(&mut pty_out_read, &mut pty_out_write, None, 0).map_err(|e| {
            let _ = CloseHandle(pty_in_read);
            let _ = CloseHandle(pty_in_write);
            WinBeltError::Win32 {
                op: "CreatePipe(pty_out)",
                message: e.to_string(),
            }
        })?;

        let size = COORD { X: 120, Y: 36 };
        let hpc: HPCON = CreatePseudoConsole(size, pty_in_read, pty_out_write, 0).map_err(|e| {
            let _ = CloseHandle(pty_in_read);
            let _ = CloseHandle(pty_in_write);
            let _ = CloseHandle(pty_out_read);
            let _ = CloseHandle(pty_out_write);
            WinBeltError::Win32 {
                op: "CreatePseudoConsole",
                message: e.to_string(),
            }
        })?;

        // Close the sides now owned by the PseudoConsole
        let _ = CloseHandle(pty_in_read);
        let _ = CloseHandle(pty_out_write);

        // Prepare PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE
        let mut attr_size: usize = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut attr_size);
        let mut attr_buf = vec![0u64; attr_size.div_ceil(8).max(1)];
        let attr_list = LPPROC_THREAD_ATTRIBUTE_LIST(attr_buf.as_mut_ptr() as *mut c_void);

        InitializeProcThreadAttributeList(Some(attr_list), 1, None, &mut attr_size).map_err(
            |e| WinBeltError::Win32 {
                op: "InitializeProcThreadAttributeList",
                message: e.to_string(),
            },
        )?;

        UpdateProcThreadAttribute(
            attr_list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(hpc.0 as *const c_void),
            size_of::<HPCON>(),
            None,
            None,
        )
        .map_err(|e| WinBeltError::Win32 {
            op: "UpdateProcThreadAttribute(PSEUDOCONSOLE)",
            message: e.to_string(),
        })?;

        let job = ProcessJob::new(&JobLimits::default())?;

        let si_ex = STARTUPINFOEXW {
            StartupInfo: STARTUPINFOW {
                cb: size_of::<STARTUPINFOEXW>() as u32,
                ..Default::default()
            },
            lpAttributeList: attr_list,
        };
        let mut pi = PROCESS_INFORMATION::default();
        let mut cmd_wide = to_wide_null(OsStr::new(&cmdline));
        let cwd_wide = to_wide_null(cwd.as_os_str());
        let env_block = build_unicode_env_block(&env_map);

        let created = CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(cmd_wide.as_mut_ptr())),
            None,
            None,
            false,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_SUSPENDED | CREATE_UNICODE_ENVIRONMENT,
            Some(env_block.as_ptr() as *const c_void),
            PCWSTR(cwd_wide.as_ptr()),
            &si_ex.StartupInfo,
            &mut pi,
        );

        DeleteProcThreadAttributeList(attr_list);

        if let Err(e) = created {
            ClosePseudoConsole(hpc);
            let _ = CloseHandle(pty_in_write);
            let _ = CloseHandle(pty_out_read);
            let _ = fs::write(&lpath, format!("Failed to start ConPTY child: {e}\n"));
            return Err(WinBeltError::Win32 {
                op: "CreateProcessW(ConPTY)",
                message: e.to_string(),
            });
        }

        let _ = job.assign_raw_handle(pi.hProcess.0);
        ResumeThread(pi.hThread);
        let _ = CloseHandle(pi.hThread);

        let mut meta = BgSessionMeta {
            id: id.to_owned(),
            supervisor_pid: std::process::id(),
            child_pid: pi.dwProcessId,
            command: command.to_vec(),
            cwd: cwd.display().to_string(),
            started_epoch: now_epoch_secs(),
            status: "running".to_owned(),
            exit_code: None,
            log_path: lpath.display().to_string(),
        };
        let _ = write_meta(&mpath, &meta);

        // Spawn Named Pipe input server (`\\.\pipe\winbelt-bg-<id>`) so `winbelt bg send`
        // can stream interactive stdin / keystrokes into the running ConPTY!
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let pipe_name_str = input_pipe_name(id);
        let pty_in_raw = pty_in_write.0 as usize;
        let input_thread = std::thread::spawn(move || {
            let pipe_w = to_wide_null(OsStr::new(&pipe_name_str));
            let pty_in = HANDLE(pty_in_raw as *mut c_void);
            while !stop_clone.load(Ordering::Relaxed) {
                let hpipe = CreateNamedPipeW(
                    PCWSTR(pipe_w.as_ptr()),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    8,
                    4096,
                    4096,
                    0,
                    None,
                );
                if hpipe == INVALID_HANDLE_VALUE || hpipe.is_invalid() {
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let _ = ConnectNamedPipe(hpipe, None);
                if stop_clone.load(Ordering::Relaxed) {
                    let _ = DisconnectNamedPipe(hpipe);
                    let _ = CloseHandle(hpipe);
                    break;
                }
                let mut buf = [0u8; 4096];
                let mut read_bytes: u32 = 0;
                while ReadFile(hpipe, Some(&mut buf), Some(&mut read_bytes), None).is_ok()
                    && read_bytes > 0
                {
                    let mut written: u32 = 0;
                    let _ = WriteFile(
                        pty_in,
                        Some(&buf[..read_bytes as usize]),
                        Some(&mut written),
                        None,
                    );
                }
                let _ = DisconnectNamedPipe(hpipe);
                let _ = CloseHandle(hpipe);
            }
        });

        // Stream ConPTY output directly to `<id>.log` on a dedicated reader thread
        let lpath_clone = lpath.clone();
        let reader_file = std::fs::File::from_raw_handle(pty_out_read.0);
        let log_thread = std::thread::spawn(move || {
            let mut reader = reader_file;
            let mut log_file = OpenOptions::new()
                .create(true)
                .append(true)
                .open(&lpath_clone)
                .ok();
            let mut buf = [0u8; 4096];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if let Some(ref mut f) = log_file {
                    let _ = f.write_all(&buf[..n]);
                    let _ = f.flush();
                }
            }
        });

        let wait_res = WaitForSingleObject(pi.hProcess, INFINITE);
        let exit_code = if wait_res == WAIT_OBJECT_0 {
            let mut code: u32 = 0;
            let _ = GetExitCodeProcess(pi.hProcess, &mut code);
            code as i32
        } else {
            1
        };

        // Wake and stop the Named Pipe input thread cleanly
        stop_flag.store(true, Ordering::Relaxed);
        let _ = OpenOptions::new().write(true).open(input_pipe_name(id));

        let _ = job.terminate(exit_code as u32);
        let _ = CloseHandle(pi.hProcess);
        ClosePseudoConsole(hpc);
        let _ = CloseHandle(pty_in_write);
        let _ = log_thread.join();
        let _ = input_thread.join();
        drop(job);

        meta.status = "exited".to_owned();
        meta.exit_code = Some(exit_code);
        let _ = write_meta(&mpath, &meta);

        Ok(exit_code)
    }
}

pub fn bg_list() -> Result<Vec<BgSessionStatus>> {
    let dir = bg_state_dir();
    let procs = list_processes().unwrap_or_default();
    let live_pids: HashSet<u32> = procs.iter().map(|p| p.pid).collect();

    // Build parent -> children map so we can find ports owned by child/grandchild workers
    let mut kids_map: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for p in &procs {
        kids_map.entry(p.parent_pid).or_default().push(p.pid);
    }

    let listening = list_ports(None, true).unwrap_or_default();
    let now = now_epoch_secs();
    let mut out = Vec::new();

    if let Ok(rd) = fs::read_dir(&dir) {
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let Ok(meta) = read_meta(&path) else {
                continue;
            };
            let alive =
                live_pids.contains(&meta.child_pid) || live_pids.contains(&meta.supervisor_pid);
            let mut tree_pids = HashSet::new();
            if alive {
                collect_tree_pids(meta.child_pid, &kids_map, &mut tree_pids);
                collect_tree_pids(meta.supervisor_pid, &kids_map, &mut tree_pids);
            }
            let mut ports: Vec<u16> = listening
                .iter()
                .filter(|p| tree_pids.contains(&p.pid))
                .map(|p| p.local_port)
                .collect();
            ports.sort();
            ports.dedup();

            let status = if alive {
                "running".to_owned()
            } else if meta.status == "running" {
                "stopped".to_owned()
            } else {
                meta.status.clone()
            };

            out.push(BgSessionStatus {
                id: meta.id,
                supervisor_pid: meta.supervisor_pid,
                child_pid: meta.child_pid,
                alive,
                status,
                exit_code: meta.exit_code,
                command: meta.command.join(" "),
                cwd: meta.cwd,
                uptime_secs: if alive {
                    now.saturating_sub(meta.started_epoch)
                } else {
                    0
                },
                listening_ports: ports,
                log_path: meta.log_path,
            });
        }
    }

    out.sort_by(|a, b| b.alive.cmp(&a.alive).then_with(|| a.id.cmp(&b.id)));
    Ok(out)
}

pub fn bg_logs(id: &str, tail: usize, raw: bool) -> Result<BgLogsResult> {
    let mpath = meta_path(id);
    let meta = read_meta(&mpath)
        .map_err(|_| WinBeltError::Message(format!("Background session '{id}' not found")))?;
    let lpath = PathBuf::from(&meta.log_path);
    let bytes = fs::read(&lpath).unwrap_or_default();
    let decoded = decode_windows_bytes(&bytes);
    let processed = if raw { decoded } else { strip_ansi(&decoded) };

    let all_lines: Vec<&str> = processed.lines().collect();
    let start = all_lines.len().saturating_sub(tail.max(1));
    let slice = &all_lines[start..];

    Ok(BgLogsResult {
        id: meta.id,
        alive: is_pid_alive(meta.child_pid) || is_pid_alive(meta.supervisor_pid),
        log_path: meta.log_path,
        lines: slice.len(),
        content: slice.join("\n"),
    })
}

pub fn bg_stop(target_id: Option<&str>, stop_all: bool) -> Result<Vec<String>> {
    let sessions = bg_list()?;
    let mut stopped = Vec::new();
    for s in sessions {
        let matched = stop_all || target_id == Some(s.id.as_str());
        if !matched {
            continue;
        }
        if s.child_pid != 0 {
            let _ = kill_process_tree(s.child_pid);
        }
        if s.supervisor_pid != 0 {
            let _ = kill_process_tree(s.supervisor_pid);
        }
        let mpath = meta_path(&s.id);
        if let Ok(mut meta) = read_meta(&mpath) {
            meta.status = "stopped".to_owned();
            let _ = write_meta(&mpath, &meta);
        }
        stopped.push(s.id);
    }

    if stopped.is_empty()
        && !stop_all
        && let Some(id) = target_id
    {
        return Err(WinBeltError::Message(format!(
            "Background session '{id}' not found"
        )));
    }
    Ok(stopped)
}

fn collect_tree_pids(pid: u32, map: &BTreeMap<u32, Vec<u32>>, out: &mut HashSet<u32>) {
    if pid == 0 || !out.insert(pid) {
        return;
    }
    if let Some(kids) = map.get(&pid) {
        for &k in kids {
            collect_tree_pids(k, map, out);
        }
    }
}

fn session_listens_on(child: u32, port: u16) -> bool {
    let Ok(entries) = list_ports(Some(port), true) else {
        return false;
    };
    let mut owners = entries
        .iter()
        .filter(|e| e.protocol.starts_with("TCP") && e.state == "LISTEN")
        .map(|e| e.pid)
        .peekable();
    if owners.peek().is_none() {
        return false;
    }
    if owners.clone().any(|pid| pid == child) {
        return true;
    }
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    for process in list_processes().unwrap_or_default() {
        children
            .entry(process.parent_pid)
            .or_default()
            .push(process.pid);
    }
    let mut tree = HashSet::new();
    collect_tree_pids(child, &children, &mut tree);
    owners.any(|pid| tree.contains(&pid))
}

fn is_pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    list_processes()
        .map(|procs| procs.iter().any(|p| p.pid == pid))
        .unwrap_or(false)
}

fn read_meta(path: &Path) -> Result<BgSessionMeta> {
    let raw = fs::read_to_string(path)?;
    serde_json::from_str(&raw).map_err(|e| WinBeltError::Config(e.to_string()))
}

fn write_meta(path: &Path, meta: &BgSessionMeta) -> Result<()> {
    let json =
        serde_json::to_string_pretty(meta).map_err(|e| WinBeltError::Config(e.to_string()))?;
    fs::write(path, json)?;
    Ok(())
}

fn to_wide_null(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_ansi_escape_sequences() {
        let dirty = "\x1b[32mREADY\x1b[0m on \x1b[1;34mhttp://localhost:3000\x1b[0m\r\n";
        assert_eq!(strip_ansi(dirty), "READY on http://localhost:3000\n");
    }
}
