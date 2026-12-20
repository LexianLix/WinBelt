mod mcp_server;
mod setup;

use anyhow::Result;
use clap::{Parser, Subcommand};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::PathBuf;
use winbelt_core::encoding::init_utf8_console;
use winbelt_core::job::JobLimits;
use winbelt_core::lock::find_file_locks;
use winbelt_core::process::{kill_process_tree, list_ports};
use winbelt_desktop::capture::{capture_screen_png, capture_window_png};
use winbelt_desktop::clipboard;
use winbelt_desktop::notify::send_notification;
use winbelt_desktop::uia::{click_point, inspect_ui_tree, invoke_element, type_text};
use winbelt_desktop::windows_ctl::{WindowAction, apply_window_action, list_windows};
use winbelt_sandbox::appcontainer::{revoke_workspace_acl, run_appcontainer_exec};
use winbelt_sandbox::doctor::{run_doctor, run_doctor_fix};
use winbelt_sandbox::hook::{evaluate_post_tool, evaluate_pre_tool, install_claude_hooks};
use winbelt_sandbox::mcp_wrap::run_mcp_wrap;
use winbelt_sandbox::pty_bg::{
    BgStartOptions, bg_list, bg_logs, bg_send, bg_start, bg_stop, run_bg_host,
};
use winbelt_sandbox::sandbox::{SandboxOptions, run_sandboxed_exec, run_sandboxed_shell};
use winbelt_sandbox::snapshot::{list_snapshots, rollback_with_options};
use winbelt_shell::{ExecOptions, run_command_str};

#[derive(Parser)]
#[command(
    name = "winbelt",
    version,
    about = "The missing Seatbelt & native Rust runtime for AI agents on Windows.",
    long_about = "WinBelt unifies a fast native POSIX shell (with glob/jq/diff/xargs), Windows Kernel AppContainer + Job Object Seatbelt sandbox, ConPTY background service manager, Restart Manager file-lock doctor, windowless MCP proxy, and Win32/UIA3 desktop control into one tiny Rust binary."
)]
struct Cli {
    /// Emit structured JSON output for AI agents and scripts
    #[arg(long, global = true)]
    json: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Execute a POSIX-style command natively with forced UTF-8, Rust Unix builtins, globs, and Job Object tree cleanup
    Exec {
        /// Working directory
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        /// Hard timeout in milliseconds (kills entire process tree)
        #[arg(long, default_value_t = 120_000)]
        timeout: u64,
        /// Optional hard memory cap in MB
        #[arg(long)]
        max_mem_mb: Option<u64>,
        /// Combined stdout + stderr capture limit in bytes (0 discards output)
        #[arg(long, default_value_t = winbelt_shell::DEFAULT_OUTPUT_BYTES)]
        max_output_bytes: usize,
        /// Extra environment variables (KEY=VALUE)
        #[arg(long = "env", short = 'e')]
        envs: Vec<String>,
        /// POSIX command string (supports &&, ||, ;, |, >, 2>&1, /dev/null, globs, env vars)
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Run a command inside WinBelt's native Windows Seatbelt sandbox (Job Object / Restricted Token / Kernel AppContainer)
    Box {
        /// Workspace root boundary (defaults to current directory)
        #[arg(long, short = 'w')]
        workspace: Option<PathBuf>,
        /// Hard timeout in milliseconds
        #[arg(long, default_value_t = 60_000)]
        timeout: u64,
        /// Combined stdout + stderr capture limit in bytes
        #[arg(long, default_value_t = winbelt_shell::DEFAULT_OUTPUT_BYTES)]
        max_output_bytes: usize,
        /// Hard memory ceiling in MB
        #[arg(long, default_value_t = 1024)]
        max_mem_mb: u64,
        /// Maximum concurrent processes inside Job Object
        #[arg(long, default_value_t = 32)]
        max_procs: u32,
        /// Optional CPU hard cap (1..=100)
        #[arg(long)]
        max_cpu: Option<u32>,
        /// Read-only workspace mode
        #[arg(long)]
        ro: bool,
        /// Scrub host secrets/API keys from child environment
        #[arg(long)]
        clean_env: bool,
        /// Block outbound network (kernel-enforced in --kernel mode, proxy-sunk in shell mode)
        #[arg(long)]
        no_net: bool,
        /// Disable before/after workspace file change audit
        #[arg(long)]
        no_audit: bool,
        /// Execute a direct external binary via Win32 Restricted Token instead of POSIX shell
        #[arg(long)]
        direct: bool,
        /// Enforce true Windows Kernel AppContainer isolation (kernel filesystem + socket boundary!)
        #[arg(long, alias = "appcontainer")]
        kernel: bool,
        /// Cache workspace NTFS ACE across repeated --kernel runs (~35ms repeat start; clean with --revoke-acl)
        #[arg(long)]
        keep_acl: bool,
        /// Revoke any cached AppContainer ACE from --workspace and exit
        #[arg(long)]
        revoke_acl: bool,
        /// Capture a lightweight rollback snapshot before execution (`winbelt rollback` to undo edits)
        #[arg(long)]
        snapshot: bool,
        /// Command string (or executable + args when --direct or --kernel is set)
        #[arg(trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Rollback a workspace to a snapshot captured by `winbelt box --snapshot`
    Rollback {
        /// Optional snapshot ID (defaults to latest snapshot for --workspace or the current directory)
        snapshot_id: Option<String>,
        /// Filter latest snapshot by workspace path
        #[arg(long, short = 'w')]
        workspace: Option<PathBuf>,
        /// Preview restore and deletion counts without modifying files
        #[arg(long, conflicts_with = "list")]
        dry_run: bool,
        /// List available rollback snapshots instead of restoring
        #[arg(long)]
        list: bool,
    },

    /// Claude Code / Cursor Hook engine (PreToolUse guard + PostToolUse auto lock/port diagnosis)
    Hook {
        #[command(subcommand)]
        op: HookCommand,
    },

    /// Manage ConPTY-supervised background dev servers with ANSI-clean logs and zero-zombie cleanup
    Bg {
        #[command(subcommand)]
        op: BgCommand,
    },

    /// Hidden ConPTY background supervisor host
    #[command(hide = true, name = "__bg-host")]
    BgHost {
        #[arg(long)]
        id: String,
        #[arg(long)]
        cwd: PathBuf,
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },

    /// Find (and optionally terminate) processes locking a file or directory via Win32 Restart Manager
    Lock {
        /// Target file or directory path
        path: PathBuf,
        /// Terminate locking process trees cleanly
        #[arg(long)]
        kill: bool,
        /// Max files to scan when target is a directory
        #[arg(long, default_value_t = 256)]
        max_files: usize,
    },

    /// Native millisecond port radar (`lsof -i` for Windows)
    Ports {
        /// Optional local port filter
        port: Option<u16>,
        /// Show all sockets (default: listening / bound only)
        #[arg(long, short = 'a')]
        all: bool,
        /// Kill processes bound to the specified port (requires explicit port)
        #[arg(long)]
        kill: bool,
    },

    /// Cleanly terminate a process and its entire descendant tree
    Kill {
        /// Root process ID
        pid: u32,
    },

    /// AppleScript for Windows: clipboard, windows, background PrintWindow capture, UIA3 tree, notifications
    Ctl {
        #[command(subcommand)]
        action: CtlCommand,
    },

    /// Windowless, CRLF-sanitized, zombie-free MCP stdio wrapper for .cmd / npx / uvx servers
    McpWrap {
        /// Working directory for child MCP server
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        /// Disable diverting stray non-JSON stdout banners to stderr
        #[arg(long)]
        no_json_filter: bool,
        /// Target MCP server command and arguments
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        cmd: Vec<String>,
    },

    /// Start the unified WinBelt JSON-RPC 2.0 MCP stdio server (18 native Windows tools)
    Mcp,

    /// Audit Windows AI-agent readiness (and optionally auto-apply safe Git fixes via --fix)
    Doctor {
        /// Automatically apply safe user-scope fixes (Git longpaths, autocrlf, quotepath)
        #[arg(long)]
        fix: bool,
    },

    /// Configure AI clients (Claude Code, Cursor, Codex, Antigravity, Gemini CLI, Windsurf) and install SKILL.md
    Setup {
        /// Install SKILL.md into ~/.agents/skills/winbelt/SKILL.md
        #[arg(long)]
        install_skill: bool,
        /// Automatically backup and merge WinBelt MCP config into detected AI client config files
        #[arg(long)]
        apply: bool,
        /// Specific client to configure when using --apply (all|claude|cursor|codex|antigravity|gemini|windsurf)
        #[arg(long, default_value = "all")]
        target: String,
        /// Preview changes without modifying any files
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum BgCommand {
    /// Start a background command inside a native Win32 ConPTY with optional readiness wait
    Start {
        /// Optional friendly session name
        #[arg(long, short = 'n')]
        name: Option<String>,
        /// Working directory
        #[arg(long, short = 'C')]
        cwd: Option<PathBuf>,
        /// Wait until this local TCP/UDP port begins listening before returning
        #[arg(long)]
        wait_port: Option<u16>,
        /// Wait until this regex matches ANSI-stripped PTY output before returning
        #[arg(long)]
        wait_regex: Option<String>,
        /// Readiness wait timeout in milliseconds
        #[arg(long, default_value_t = 15_000)]
        wait_timeout: u64,
        /// Command and arguments to run in ConPTY
        #[arg(required = true, trailing_var_arg = true, allow_hyphen_values = true)]
        command: Vec<String>,
    },
    /// List background ConPTY sessions and their listening ports
    List,
    /// Read recent logs from a background ConPTY session
    Logs {
        id: String,
        #[arg(long, default_value_t = 80)]
        tail: usize,
        /// Keep raw VT100/ANSI escape sequences
        #[arg(long)]
        raw: bool,
    },
    /// Send interactive text or control keys (e.g. `r\n`, `\x03`) to a running ConPTY session
    Send {
        id: String,
        /// Input text (supports \n, \r, \t, \x03 Ctrl-C)
        text: String,
        /// Append CRLF Enter after text
        #[arg(long)]
        enter: bool,
    },
    /// Stop one or all background ConPTY sessions (kills entire child process tree)
    Stop {
        id: Option<String>,
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
enum HookCommand {
    /// Evaluate a Claude Code PreToolUse JSON event on stdin (guards ~/.ssh, system dirs, root wipes)
    PreTool,
    /// Evaluate a Claude Code PostToolUse JSON event on stdin (auto-diagnoses os error 32 locks & EADDRINUSE ports)
    PostTool,
    /// Safely backup and install WinBelt PreToolUse/PostToolUse hooks into ~/.claude/settings.json
    InstallClaude {
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum CtlCommand {
    /// Read, write, clear, or save clipboard image
    Clipboard {
        #[command(subcommand)]
        op: ClipboardOp,
    },
    /// List, focus, move/resize, minimize, maximize, restore, or close desktop windows
    Windows {
        #[command(subcommand)]
        op: Option<WindowOp>,
    },
    /// Capture a background window (PrintWindow) or primary screen to PNG
    Capture {
        /// Window query (title substring, process name, HWND, or pid:N). Omit for full screen.
        #[arg(long, short = 'w')]
        window: Option<String>,
        /// Output PNG file path
        #[arg(long, short = 'o')]
        output: PathBuf,
    },
    /// Inspect and interact with Windows UI Automation (UIA3) controls
    Ui {
        #[command(subcommand)]
        op: UiOp,
    },
    /// Send a native Windows desktop toast notification
    Notify { title: String, body: String },
}

#[derive(Subcommand)]
enum ClipboardOp {
    Get,
    Set { text: String },
    Clear,
    Image { output: PathBuf },
}

#[derive(Subcommand)]
enum WindowOp {
    List {
        #[arg(long)]
        all: bool,
    },
    Focus {
        window: String,
    },
    Minimize {
        window: String,
    },
    Maximize {
        window: String,
    },
    Restore {
        window: String,
    },
    Close {
        window: String,
    },
    Move {
        window: String,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    },
}

#[derive(Subcommand)]
enum UiOp {
    Tree {
        #[arg(long, short = 'w')]
        window: String,
        #[arg(long, default_value_t = 4)]
        depth: usize,
        #[arg(long, default_value_t = 200)]
        max_nodes: usize,
    },
    Invoke {
        #[arg(long, short = 'w')]
        window: String,
        #[arg(long, short = 'e')]
        element: String,
    },
    Type {
        #[arg(long, short = 'w')]
        window: String,
        #[arg(long, short = 'e')]
        element: Option<String>,
        text: String,
    },
    Click {
        x: i32,
        y: i32,
        #[arg(long)]
        double: bool,
        #[arg(long)]
        right: bool,
    },
}

fn print_error_json(exit_code: i32, error_code: &str, message: &str) {
    println!(
        "{}",
        serde_json::json!({
            "exit_code": exit_code, "error_code": error_code,
            "stderr": message, "stdout": "", "timed_out": false
        })
    );
}

fn main() {
    init_utf8_console();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e)
            if e.use_stderr()
                && std::env::args_os()
                    .skip(1)
                    .take_while(|v| v != "--")
                    .any(|v| v == "--json") =>
        {
            print_error_json(e.exit_code(), "INVALID_ARGUMENT", &e.to_string());
            std::process::exit(e.exit_code());
        }
        Err(e) => e.exit(),
    };
    let json = cli.json;
    let exit_code = match run(cli) {
        Ok(code) => code,
        Err(e) => {
            if json {
                print_error_json(1, "RUNTIME_ERROR", &e.to_string());
            } else {
                eprintln!("winbelt error: {e}");
            }
            1
        }
    };
    if exit_code != 0 {
        std::process::exit(exit_code);
    }
}

fn run(cli: Cli) -> Result<i32> {
    let as_json = cli.json;
    match cli.command {
        Commands::Exec {
            cwd,
            timeout,
            max_mem_mb,
            max_output_bytes,
            envs,
            command,
        } => {
            let mut env_map = BTreeMap::new();
            for pair in envs {
                if let Some((k, v)) = pair.split_once('=') {
                    env_map.insert(k.to_owned(), v.to_owned());
                }
            }
            let opts = ExecOptions {
                cwd: cwd.unwrap_or_else(|| {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                }),
                env: env_map,
                max_output_bytes,
                live_output: !as_json,
                timeout_ms: Some(timeout),
                job_limits: JobLimits {
                    memory_limit_bytes: max_mem_mb.map(|mb| (mb as usize) * 1024 * 1024),
                    ..Default::default()
                },
                ..Default::default()
            };
            let res = run_command_str(&command.join(" "), &opts)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                print!("{}", res.stdout);
                eprint!("{}", res.stderr);
                if res.output_truncated {
                    eprintln!("winbelt: output truncated at {max_output_bytes} bytes");
                }
            }
            Ok(res.exit_code)
        }

        Commands::Box {
            workspace,
            timeout,
            max_mem_mb,
            max_output_bytes,
            max_procs,
            max_cpu,
            ro,
            clean_env,
            no_net,
            no_audit,
            direct,
            kernel,
            keep_acl,
            revoke_acl,
            snapshot,
            command,
        } => {
            let ws_dir = workspace
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            if revoke_acl {
                revoke_workspace_acl(&ws_dir)?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "revoked_workspace": ws_dir.display().to_string()
                        }))?
                    );
                } else {
                    println!("Revoked cached AppContainer ACE on {}", ws_dir.display());
                }
                return Ok(0);
            }
            if command.is_empty() {
                anyhow::bail!("winbelt box requires a command (or pass --revoke-acl)");
            }
            let opts = SandboxOptions {
                workspace: ws_dir,
                max_output_bytes,
                timeout_ms: timeout,
                memory_limit_mb: Some(max_mem_mb),
                max_processes: Some(max_procs),
                cpu_max_percent: max_cpu,
                read_only: ro,
                clean_env,
                no_net,
                audit_changes: !no_audit,
                snapshot,
                keep_acl,
                restricted_token: true,
                extra_env: BTreeMap::new(),
            };
            let res = if kernel {
                if command.len() == 1 && command[0].contains([' ', '&', '|', '>', '<']) {
                    run_appcontainer_exec(
                        "cmd.exe",
                        &["/D".into(), "/C".into(), command[0].clone()],
                        &opts,
                    )?
                } else {
                    let (prog, rest) = command.split_first().unwrap();
                    run_appcontainer_exec(prog, rest, &opts)?
                }
            } else if direct {
                let (prog, rest) = command.split_first().unwrap();
                run_sandboxed_exec(prog, rest, &opts)?
            } else {
                run_sandboxed_shell(&command.join(" "), &opts)?
            };
            if as_json {
                println!("{}", serde_json::to_string_pretty(&res)?);
            } else {
                print!("{}", res.stdout);
                eprint!("{}", res.stderr);
                if res.output_truncated {
                    eprintln!("winbelt: output truncated at {max_output_bytes} bytes");
                }
                if let Some(ref audit) = res.audit
                    && (!audit.created.is_empty()
                        || !audit.modified.is_empty()
                        || !audit.deleted.is_empty())
                {
                    eprintln!(
                        "[winbelt box] mode={} duration={}ms created={} modified={} deleted={}",
                        res.isolation_mode,
                        res.duration_ms,
                        audit.created.len(),
                        audit.modified.len(),
                        audit.deleted.len()
                    );
                }
                if let Some(ref snap_id) = res.snapshot_id {
                    eprintln!(
                        "[winbelt box] snapshot={snap_id} (undo via `winbelt rollback {snap_id}`)"
                    );
                }
            }
            Ok(res.exit_code)
        }

        Commands::Rollback {
            snapshot_id,
            workspace,
            list,
            dry_run,
        } => {
            if list {
                let snaps = list_snapshots()?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&snaps)?);
                } else if snaps.is_empty() {
                    println!("No rollback snapshots found.");
                } else {
                    println!("{:<22} {:<8} WORKSPACE", "SNAPSHOT_ID", "FILES");
                    for s in &snaps {
                        println!("{:<22} {:<8} {}", s.id, s.file_count, s.workspace);
                    }
                }
            } else {
                let rep =
                    rollback_with_options(snapshot_id.as_deref(), workspace.as_deref(), dry_run)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&rep)?);
                } else {
                    if !rep.deletion_enabled {
                        eprintln!(
                            "Partial or legacy snapshot: only backed-up files can be restored. Deletion disabled."
                        );
                    }
                    println!(
                        "{} '{}' -> restore {} file(s), remove {} new file(s) in {}",
                        if dry_run { "Preview" } else { "Completed" },
                        rep.snapshot_id,
                        rep.restored_files,
                        rep.removed_new_files,
                        rep.workspace
                    );
                }
            }
            Ok(0)
        }

        Commands::Hook { op } => match op {
            HookCommand::PreTool => {
                let mut raw = String::new();
                std::io::stdin().read_to_string(&mut raw)?;
                let payload: serde_json::Value =
                    serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
                let out = evaluate_pre_tool(&payload);
                println!("{}", serde_json::to_string(&out)?);
                Ok(0)
            }
            HookCommand::PostTool => {
                let mut raw = String::new();
                std::io::stdin().read_to_string(&mut raw)?;
                let payload: serde_json::Value =
                    serde_json::from_str(&raw).unwrap_or(serde_json::Value::Null);
                let out = evaluate_post_tool(&payload);
                println!("{}", serde_json::to_string(&out)?);
                Ok(0)
            }
            HookCommand::InstallClaude { dry_run } => {
                let exe = std::env::current_exe()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|_| "winbelt".to_owned());
                let res = install_claude_hooks(&exe, dry_run);
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!("[{}] {}", res.status, res.path);
                    if let Some(ref bak) = res.backup {
                        println!("Backup: {bak}");
                    }
                }
                Ok(0)
            }
        },

        Commands::Bg { op } => match op {
            BgCommand::Start {
                name,
                cwd,
                wait_port,
                wait_regex,
                wait_timeout,
                command,
            } => {
                let opts = BgStartOptions {
                    id: name,
                    cwd: cwd.unwrap_or_else(|| {
                        std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                    }),
                    command,
                    wait_port,
                    wait_regex,
                    wait_timeout_ms: wait_timeout,
                };
                let res = bg_start(&opts)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else {
                    println!(
                        "Session '{}' started (child_pid={}, ready={}, alive={}, waited={}ms)",
                        res.id, res.child_pid, res.ready, res.alive, res.waited_ms
                    );
                    if let Some(reason) = &res.readiness_error {
                        eprintln!("{reason}");
                    }
                    if !res.recent_logs.is_empty() {
                        println!("--- recent logs ---\n{}", res.recent_logs);
                    }
                }
                Ok(if res.ready { 0 } else { 1 })
            }
            BgCommand::List => {
                let list = bg_list()?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else if list.is_empty() {
                    println!("No background ConPTY sessions.");
                } else {
                    println!(
                        "{:<16} {:<9} {:<7} {:<12} COMMAND",
                        "ID", "STATUS", "PID", "PORTS"
                    );
                    for s in &list {
                        let ports = if s.listening_ports.is_empty() {
                            "-".to_owned()
                        } else {
                            s.listening_ports
                                .iter()
                                .map(|p| p.to_string())
                                .collect::<Vec<_>>()
                                .join(",")
                        };
                        println!(
                            "{:<16} {:<9} {:<7} {:<12} {}",
                            s.id, s.status, s.child_pid, ports, s.command
                        );
                    }
                }
                Ok(0)
            }
            BgCommand::Logs { id, tail, raw } => {
                let res = bg_logs(&id, tail, raw)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&res)?);
                } else if !res.content.is_empty() {
                    println!("{}", res.content);
                }
                Ok(0)
            }
            BgCommand::Send { id, text, enter } => {
                let bytes = bg_send(&id, &text, enter)?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({
                            "ok": true,
                            "id": id,
                            "bytes_sent": bytes
                        }))?
                    );
                } else {
                    println!("Sent {bytes} byte(s) to ConPTY session '{id}'");
                }
                Ok(0)
            }
            BgCommand::Stop { id, all } => {
                if id.is_none() && !all {
                    anyhow::bail!("Specify a session ID or pass --all");
                }
                let stopped = bg_stop(id.as_deref(), all)?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({ "stopped": stopped }))?
                    );
                } else {
                    println!("Stopped session(s): {stopped:?}");
                }
                Ok(0)
            }
        },

        Commands::BgHost { id, cwd, command } => {
            let code = run_bg_host(&id, &cwd, &command)?;
            Ok(code)
        }

        Commands::Lock {
            path,
            kill,
            max_files,
        } => {
            let holders = find_file_locks(&path, max_files)?;
            let mut killed_pids = Vec::new();
            if kill {
                for h in &holders {
                    if let Ok(pids) = kill_process_tree(h.pid) {
                        killed_pids.extend(pids);
                    }
                }
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "path": path.display().to_string(),
                        "locked": !holders.is_empty(),
                        "holders": holders,
                        "killed_pids": killed_pids
                    }))?
                );
            } else if holders.is_empty() {
                println!("No locks found on {}", path.display());
            } else {
                println!("Locked by {} process(es):", holders.len());
                for h in &holders {
                    println!(
                        "  PID {:<7} {:<24} {}",
                        h.pid,
                        h.name,
                        h.executable.as_deref().unwrap_or("")
                    );
                }
                if !killed_pids.is_empty() {
                    println!("Terminated PIDs: {killed_pids:?}");
                }
            }
            Ok(0)
        }

        Commands::Ports { port, all, kill } => {
            let entries = list_ports(port, !all)?;
            let mut killed_pids = Vec::new();
            if kill {
                if port.is_none() {
                    anyhow::bail!("--kill requires specifying a concrete port number");
                }
                let mut seen = std::collections::BTreeSet::new();
                for e in &entries {
                    if seen.insert(e.pid)
                        && let Ok(pids) = kill_process_tree(e.pid)
                    {
                        killed_pids.extend(pids);
                    }
                }
            }
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({
                        "entries": entries,
                        "killed_pids": killed_pids
                    }))?
                );
            } else if entries.is_empty() {
                println!("No matching sockets found.");
            } else {
                println!(
                    "{:<6} {:<24} {:<12} {:<7} PROCESS",
                    "PROTO", "LOCAL", "STATE", "PID"
                );
                for e in &entries {
                    println!(
                        "{:<6} {:<24} {:<12} {:<7} {}",
                        e.protocol,
                        format!("{}:{}", e.local_addr, e.local_port),
                        e.state,
                        e.pid,
                        e.process_name
                    );
                }
                if !killed_pids.is_empty() {
                    println!("Terminated PIDs: {killed_pids:?}");
                }
            }
            Ok(0)
        }

        Commands::Kill { pid } => {
            let killed = kill_process_tree(pid)?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "killed_pids": killed }))?
                );
            } else {
                println!("Terminated process tree: {killed:?}");
            }
            Ok(0)
        }

        Commands::Ctl { action } => run_ctl(action, as_json),

        Commands::McpWrap {
            cwd,
            no_json_filter,
            cmd,
        } => {
            let (prog, rest) = cmd.split_first().unwrap();
            let code = run_mcp_wrap(prog, rest, cwd.as_deref(), !no_json_filter)?;
            Ok(code)
        }

        Commands::Mcp => {
            mcp_server::run_mcp_server()?;
            Ok(0)
        }

        Commands::Doctor { fix } => {
            if fix {
                let fx = run_doctor_fix();
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&fx)?);
                } else {
                    if fx.applied.is_empty() {
                        println!("No automatic fixes needed.");
                    } else {
                        println!("Applied {} fix(es):", fx.applied.len());
                        for item in &fx.applied {
                            println!("  [FIXED] {item}");
                        }
                    }
                    if !fx.manual_required.is_empty() {
                        println!("\nOptional manual / admin items:");
                        for m in &fx.manual_required {
                            println!("  - {m}");
                        }
                    }
                    println!();
                    print_doctor_report(&fx.report_after);
                }
                Ok(if fx.report_after.summary.fail > 0 {
                    1
                } else {
                    0
                })
            } else {
                let report = run_doctor();
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&report)?);
                } else {
                    print_doctor_report(&report);
                    if report.summary.warn > 0 {
                        println!(
                            "\nTip: run `winbelt doctor --fix` to apply safe Git/UTF-8 fixes automatically."
                        );
                    }
                }
                Ok(if report.summary.fail > 0 { 1 } else { 0 })
            }
        }

        Commands::Setup {
            install_skill,
            apply,
            target,
            dry_run,
        } => {
            let out = setup::run_setup(install_skill, apply, &target, dry_run)?;
            if as_json {
                println!("{}", serde_json::to_string_pretty(&out)?);
            } else {
                println!("WinBelt binary: {}\n", out.winbelt_binary);
                if !out.client_actions.is_empty() {
                    println!("AI Client MCP Auto-Configuration:");
                    for a in &out.client_actions {
                        let bak = a
                            .backup
                            .as_deref()
                            .map(|b| format!(" (backup: {b})"))
                            .unwrap_or_default();
                        let det = a
                            .detail
                            .as_deref()
                            .map(|d| format!(" — {d}"))
                            .unwrap_or_default();
                        println!("  [{:<18}] {:<12} {}{bak}{det}", a.status, a.client, a.path);
                    }
                    println!();
                } else {
                    println!(
                        "Add to your MCP client config (Claude Code / Cursor / Codex / Antigravity / Gemini CLI):"
                    );
                    println!("{}\n", serde_json::to_string_pretty(&out.mcp_snippet)?);
                    println!("Wrap noisy Windows .cmd / npx / uvx MCP servers cleanly:");
                    println!("{}\n", serde_json::to_string_pretty(&out.mcp_wrap_example)?);
                }
                if !out.installed_files.is_empty() {
                    println!("Installed skill files:");
                    for f in &out.installed_files {
                        println!("  - {f}");
                    }
                } else {
                    println!(
                        "Tip: run `winbelt setup --apply --dry-run` to preview auto-configuring detected AI clients + SKILL.md"
                    );
                }
            }
            Ok(0)
        }
    }
}

fn print_doctor_report(report: &winbelt_sandbox::doctor::DoctorReport) {
    println!(
        "WinBelt Doctor ({}) — {} ok, {} warn, {} fail\n",
        report.platform, report.summary.ok, report.summary.warn, report.summary.fail
    );
    for c in &report.checks {
        let badge = match c.status.as_str() {
            "ok" => "[OK]  ",
            "warn" => "[WARN]",
            _ => "[FAIL]",
        };
        println!("{badge} {}: {}", c.title, c.detail);
        if let Some(ref hint) = c.fix_hint {
            println!("       Fix: {hint}");
        }
    }
    println!("\nToolchain:");
    for (tool, path) in &report.toolchain {
        match path {
            Some(p) => println!("  {tool:<8} {p}"),
            None => println!("  {tool:<8} (not found)"),
        }
    }
    if !report.active_dev_ports.is_empty() {
        println!("\nActive Dev Ports: {:?}", report.active_dev_ports);
    }
}

fn run_ctl(action: CtlCommand, as_json: bool) -> Result<i32> {
    match action {
        CtlCommand::Clipboard { op } => match op {
            ClipboardOp::Get => {
                let text = clipboard::get_text()?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({ "text": text }))?
                    );
                } else {
                    print!("{text}");
                }
            }
            ClipboardOp::Set { text } => {
                clipboard::set_text(&text)?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({ "ok": true }))?
                    );
                }
            }
            ClipboardOp::Clear => {
                clipboard::clear()?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(&serde_json::json!({ "ok": true }))?
                    );
                }
            }
            ClipboardOp::Image { output } => {
                let info = clipboard::save_image_png(&output)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&info)?);
                } else {
                    println!(
                        "Saved clipboard image {}x{} ({} bytes) -> {}",
                        info.width, info.height, info.bytes, info.path
                    );
                }
            }
        },
        CtlCommand::Windows { op } => match op.unwrap_or(WindowOp::List { all: false }) {
            WindowOp::List { all } => {
                let list = list_windows(all)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    println!("{:<12} {:<7} {:<20} TITLE", "HWND", "PID", "PROCESS");
                    for w in &list {
                        let mark = if w.active { "*" } else { " " };
                        println!(
                            "{mark}{:<11} {:<7} {:<20} {}",
                            w.hwnd_hex, w.pid, w.process_name, w.title
                        );
                    }
                }
            }
            WindowOp::Focus { window } => {
                let info = apply_window_action(&window, WindowAction::Focus)?;
                print_win_action(&info, "Focused", as_json)?;
            }
            WindowOp::Minimize { window } => {
                let info = apply_window_action(&window, WindowAction::Minimize)?;
                print_win_action(&info, "Minimized", as_json)?;
            }
            WindowOp::Maximize { window } => {
                let info = apply_window_action(&window, WindowAction::Maximize)?;
                print_win_action(&info, "Maximized", as_json)?;
            }
            WindowOp::Restore { window } => {
                let info = apply_window_action(&window, WindowAction::Restore)?;
                print_win_action(&info, "Restored", as_json)?;
            }
            WindowOp::Close { window } => {
                let info = apply_window_action(&window, WindowAction::Close)?;
                print_win_action(&info, "Sent WM_CLOSE to", as_json)?;
            }
            WindowOp::Move {
                window,
                x,
                y,
                width,
                height,
            } => {
                let info = apply_window_action(
                    &window,
                    WindowAction::MoveResize {
                        x,
                        y,
                        w: width,
                        h: height,
                    },
                )?;
                print_win_action(&info, "Moved/Resized", as_json)?;
            }
        },
        CtlCommand::Capture { window, output } => {
            let info = if let Some(w) = window {
                capture_window_png(&w, &output)?
            } else {
                capture_screen_png(&output)?
            };
            if as_json {
                println!("{}", serde_json::to_string_pretty(&info)?);
            } else {
                println!(
                    "Captured {} ({}x{}, {} bytes) -> {}",
                    info.target, info.width, info.height, info.bytes, info.path
                );
            }
        }
        CtlCommand::Ui { op } => match op {
            UiOp::Tree {
                window,
                depth,
                max_nodes,
            } => {
                let tree = inspect_ui_tree(&window, depth, max_nodes)?;
                if as_json {
                    println!("{}", serde_json::to_string_pretty(&tree)?);
                } else {
                    print_ui_node(&tree, 0);
                }
            }
            UiOp::Invoke { window, element } => {
                let detail = invoke_element(&window, &element)?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &serde_json::json!({ "ok": true, "detail": detail })
                        )?
                    );
                } else {
                    println!("{detail}");
                }
            }
            UiOp::Type {
                window,
                element,
                text,
            } => {
                let detail = type_text(&window, element.as_deref(), &text)?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &serde_json::json!({ "ok": true, "detail": detail })
                        )?
                    );
                } else {
                    println!("{detail}");
                }
            }
            UiOp::Click {
                x,
                y,
                double,
                right,
            } => {
                click_point(x, y, double, right)?;
                if as_json {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &serde_json::json!({ "ok": true, "x": x, "y": y })
                        )?
                    );
                } else {
                    println!("Clicked ({x}, {y})");
                }
            }
        },
        CtlCommand::Notify { title, body } => {
            send_notification(&title, &body)?;
            if as_json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&serde_json::json!({ "ok": true }))?
                );
            } else {
                println!("Notification sent: {title}");
            }
        }
    }
    Ok(0)
}

fn print_win_action(
    info: &winbelt_desktop::windows_ctl::WindowInfo,
    verb: &str,
    as_json: bool,
) -> Result<()> {
    if as_json {
        println!("{}", serde_json::to_string_pretty(info)?);
    } else {
        println!("{verb}: {} ({})", info.title, info.hwnd_hex);
    }
    Ok(())
}

fn print_ui_node(node: &winbelt_desktop::uia::UiNode, indent: usize) {
    let pad = "  ".repeat(indent);
    let aid = if node.automation_id.is_empty() {
        String::new()
    } else {
        format!(" id={}", node.automation_id)
    };
    let val = node
        .value
        .as_deref()
        .map(|v| format!(" val=\"{v}\""))
        .unwrap_or_default();
    println!(
        "{pad}[{}] \"{}\"{aid}{val} ({},{},{}x{})",
        node.control_type, node.name, node.rect.x, node.rect.y, node.rect.width, node.rect.height
    );
    for child in &node.children {
        print_ui_node(child, indent + 1);
    }
}
