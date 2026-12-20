use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use winbelt_core::job::JobLimits;
use winbelt_core::lock::find_file_locks;
use winbelt_core::process::{kill_process_tree, list_ports};
use winbelt_desktop::capture::{capture_screen_png, capture_window_png};
use winbelt_desktop::clipboard;
use winbelt_desktop::notify::send_notification;
use winbelt_desktop::uia::{click_point, inspect_ui_tree, invoke_element, type_text};
use winbelt_desktop::windows_ctl::{WindowAction, apply_window_action, list_windows};
use winbelt_sandbox::appcontainer::run_appcontainer_exec;
use winbelt_sandbox::doctor::run_doctor;
use winbelt_sandbox::pty_bg::{BgStartOptions, bg_list, bg_logs, bg_send, bg_start, bg_stop};
use winbelt_sandbox::sandbox::{SandboxOptions, run_sandboxed_shell};
use winbelt_shell::{ExecOptions, run_command_str};

const SERVER_NAME: &str = "winbelt";
const SERVER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Run the unified WinBelt MCP server over newline-delimited JSON-RPC 2.0 stdio.
pub fn run_mcp_server() -> anyhow::Result<()> {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut out = stdout.lock();

    let mut line = String::new();
    loop {
        line.clear();
        let n = reader.read_line(&mut line)?;
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let req: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                let err = json!({
                    "jsonrpc": "2.0",
                    "id": Value::Null,
                    "error": { "code": -32700, "message": format!("Parse error: {e}") }
                });
                writeln!(out, "{err}")?;
                out.flush()?;
                continue;
            }
        };

        let id = req.get("id").cloned();
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        // Notifications have no `id` and expect no response.
        if id.is_none() || method.starts_with("notifications/") {
            continue;
        }
        let req_id = id.unwrap();

        let response = match method {
            "initialize" => {
                let client_proto = params
                    .get("protocolVersion")
                    .and_then(|v| v.as_str())
                    .unwrap_or("2024-11-05");
                json!({
                    "jsonrpc": "2.0",
                    "id": req_id,
                    "result": {
                        "protocolVersion": client_proto,
                        "capabilities": {
                            "tools": { "listChanged": false }
                        },
                        "serverInfo": {
                            "name": SERVER_NAME,
                            "version": SERVER_VERSION
                        }
                    }
                })
            }
            "ping" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": {}
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "result": { "tools": tool_definitions() }
            }),
            "tools/call" => {
                let tool_name = params.get("name").and_then(|v| v.as_str()).unwrap_or("");
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match dispatch_tool(tool_name, &args) {
                    Ok(payload) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [
                                {
                                    "type": "text",
                                    "text": serde_json::to_string_pretty(&payload).unwrap_or_else(|_| payload.to_string())
                                }
                            ],
                            "isError": false
                        }
                    }),
                    Err(e) => json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "result": {
                            "content": [
                                { "type": "text", "text": e }
                            ],
                            "isError": true
                        }
                    }),
                }
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": req_id,
                "error": {
                    "code": -32601,
                    "message": format!("Method not found: {method}")
                }
            }),
        };

        writeln!(out, "{response}")?;
        out.flush()?;
    }

    Ok(())
}

fn dispatch_tool(name: &str, args: &Value) -> Result<Value, String> {
    match name {
        "winbelt_exec" => {
            let cmd = req_str(args, "command")?;
            let cwd = opt_str(args, "cwd")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let timeout_ms = args
                .get("timeout_ms")
                .and_then(|v| v.as_u64())
                .or(Some(120_000));
            let max_mem_mb = args.get("max_memory_mb").and_then(|v| v.as_u64());
            let mut env = BTreeMap::new();
            if let Some(obj) = args.get("env").and_then(|v| v.as_object()) {
                for (k, v) in obj {
                    if let Some(s) = v.as_str() {
                        env.insert(k.clone(), s.to_owned());
                    }
                }
            }
            let opts = ExecOptions {
                cwd,
                env,
                timeout_ms,
                max_output_bytes: output_limit(args)?,
                job_limits: JobLimits {
                    memory_limit_bytes: max_mem_mb.map(|mb| (mb as usize) * 1024 * 1024),
                    ..Default::default()
                },
                ..Default::default()
            };
            let res = run_command_str(&cmd, &opts).map_err(|e| e.to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        "winbelt_sandbox_run" => {
            let cmd = req_str(args, "command")?;
            let workspace = opt_str(args, "workspace")
                .map(PathBuf::from)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
            let opts = SandboxOptions {
                max_output_bytes: output_limit(args)?,
                workspace,
                timeout_ms: args
                    .get("timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(60_000),
                memory_limit_mb: args
                    .get("max_memory_mb")
                    .and_then(|v| v.as_u64())
                    .or(Some(1024)),
                max_processes: args
                    .get("max_processes")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32)
                    .or(Some(32)),
                cpu_max_percent: args
                    .get("max_cpu_percent")
                    .and_then(|v| v.as_u64())
                    .map(|n| n as u32),
                read_only: args
                    .get("read_only")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                clean_env: args
                    .get("clean_env")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                no_net: args
                    .get("no_net")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                audit_changes: args
                    .get("audit_changes")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true),
                snapshot: args
                    .get("snapshot")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                keep_acl: args
                    .get("keep_acl")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false),
                restricted_token: true,
                extra_env: BTreeMap::new(),
            };
            let kernel = args
                .get("kernel_isolation")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let res = if kernel {
                run_appcontainer_exec("cmd.exe", &["/D".into(), "/C".into(), cmd], &opts)
                    .map_err(|e| e.to_string())?
            } else {
                run_sandboxed_shell(&cmd, &opts).map_err(|e| e.to_string())?
            };
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        "winbelt_bg_start" => {
            let cmd_arr: Vec<String> =
                if let Some(arr) = args.get("command").and_then(|v| v.as_array()) {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_owned()))
                        .collect()
                } else {
                    let s = req_str(args, "command")?;
                    vec!["cmd.exe".to_owned(), "/D".to_owned(), "/C".to_owned(), s]
                };
            let opts = BgStartOptions {
                id: opt_str(args, "name"),
                cwd: opt_str(args, "cwd").map(PathBuf::from).unwrap_or_else(|| {
                    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
                }),
                command: cmd_arr,
                wait_port: args
                    .get("wait_port")
                    .and_then(|v| v.as_u64())
                    .map(|p| p as u16),
                wait_regex: opt_str(args, "wait_regex"),
                wait_timeout_ms: args
                    .get("wait_timeout_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(15_000),
            };
            let res = bg_start(&opts).map_err(|e| e.to_string())?;
            serde_json::to_value(res).map_err(|e| e.to_string())
        }
        "winbelt_bg_logs" => {
            let id = opt_str(args, "id");
            if let Some(session_id) = id {
                let tail = args.get("tail").and_then(|v| v.as_u64()).unwrap_or(80) as usize;
                let raw = args.get("raw").and_then(|v| v.as_bool()).unwrap_or(false);
                let res = bg_logs(&session_id, tail, raw).map_err(|e| e.to_string())?;
                serde_json::to_value(res).map_err(|e| e.to_string())
            } else {
                let list = bg_list().map_err(|e| e.to_string())?;
                serde_json::to_value(list).map_err(|e| e.to_string())
            }
        }
        "winbelt_bg_send" => {
            let id = req_str(args, "id")?;
            let text = req_str(args, "text")?;
            let enter = args.get("enter").and_then(|v| v.as_bool()).unwrap_or(false);
            let bytes = bg_send(&id, &text, enter).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "id": id, "bytes_sent": bytes }))
        }
        "winbelt_bg_stop" => {
            let id = opt_str(args, "id");
            let all = args.get("all").and_then(|v| v.as_bool()).unwrap_or(false);
            let stopped = bg_stop(id.as_deref(), all).map_err(|e| e.to_string())?;
            Ok(json!({ "stopped": stopped }))
        }
        "winbelt_find_lock" => {
            let path = PathBuf::from(req_str(args, "path")?);
            let max_files = args
                .get("max_files")
                .and_then(|v| v.as_u64())
                .unwrap_or(256) as usize;
            let holders = find_file_locks(&path, max_files).map_err(|e| e.to_string())?;
            Ok(json!({
                "path": path.display().to_string(),
                "locked": !holders.is_empty(),
                "holders": holders
            }))
        }
        "winbelt_ports" => {
            let port = args.get("port").and_then(|v| v.as_u64()).map(|p| p as u16);
            let listen_only = args
                .get("listening_only")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            let entries = list_ports(port, listen_only).map_err(|e| e.to_string())?;
            serde_json::to_value(entries).map_err(|e| e.to_string())
        }
        "winbelt_kill_tree" => {
            let mut target_pids: Vec<u32> = Vec::new();
            if let Some(pid) = args.get("pid").and_then(|v| v.as_u64()) {
                target_pids.push(pid as u32);
            }
            if let Some(port) = args.get("port").and_then(|v| v.as_u64()) {
                let entries = list_ports(Some(port as u16), false).map_err(|e| e.to_string())?;
                for e in entries {
                    if !target_pids.contains(&e.pid) {
                        target_pids.push(e.pid);
                    }
                }
            }
            if target_pids.is_empty() {
                return Err("Provide either `pid` or `port`".to_owned());
            }
            let mut killed = Vec::new();
            for pid in target_pids {
                let list = kill_process_tree(pid).map_err(|e| e.to_string())?;
                killed.extend(list);
            }
            Ok(json!({ "killed_pids": killed }))
        }
        "winbelt_clipboard_get" => {
            let text = clipboard::get_text().map_err(|e| e.to_string())?;
            Ok(json!({ "text": text }))
        }
        "winbelt_clipboard_set" => {
            let text = req_str(args, "text")?;
            clipboard::set_text(&text).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true, "chars": text.chars().count() }))
        }
        "winbelt_windows_list" => {
            let include_invisible = args
                .get("include_invisible")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let list = list_windows(include_invisible).map_err(|e| e.to_string())?;
            serde_json::to_value(list).map_err(|e| e.to_string())
        }
        "winbelt_window_action" => {
            let query = req_str(args, "window")?;
            let action_str = req_str(args, "action")?;
            let action = match action_str.to_lowercase().as_str() {
                "focus" => WindowAction::Focus,
                "minimize" => WindowAction::Minimize,
                "maximize" => WindowAction::Maximize,
                "restore" => WindowAction::Restore,
                "close" => WindowAction::Close,
                "move_resize" => WindowAction::MoveResize {
                    x: args.get("x").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                    y: args.get("y").and_then(|v| v.as_i64()).unwrap_or(0) as i32,
                    w: args.get("width").and_then(|v| v.as_i64()).unwrap_or(1200) as i32,
                    h: args.get("height").and_then(|v| v.as_i64()).unwrap_or(800) as i32,
                },
                other => return Err(format!("Unknown window action: {other}")),
            };
            let info = apply_window_action(&query, action).map_err(|e| e.to_string())?;
            serde_json::to_value(info).map_err(|e| e.to_string())
        }
        "winbelt_capture" => {
            let out_path = opt_str(args, "output_path")
                .map(PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::temp_dir().join(format!("winbelt-capture-{}.png", std::process::id()))
                });
            let info = if let Some(win) = opt_str(args, "window") {
                capture_window_png(&win, &out_path).map_err(|e| e.to_string())?
            } else {
                capture_screen_png(&out_path).map_err(|e| e.to_string())?
            };
            serde_json::to_value(info).map_err(|e| e.to_string())
        }
        "winbelt_ui_tree" => {
            let win = req_str(args, "window")?;
            let depth = args.get("depth").and_then(|v| v.as_u64()).unwrap_or(4) as usize;
            let max_nodes = args
                .get("max_nodes")
                .and_then(|v| v.as_u64())
                .unwrap_or(200) as usize;
            let tree = inspect_ui_tree(&win, depth, max_nodes).map_err(|e| e.to_string())?;
            serde_json::to_value(tree).map_err(|e| e.to_string())
        }
        "winbelt_ui_action" => {
            let kind = req_str(args, "kind")?;
            match kind.as_str() {
                "invoke" => {
                    let win = req_str(args, "window")?;
                    let elem = req_str(args, "element")?;
                    let msg = invoke_element(&win, &elem).map_err(|e| e.to_string())?;
                    Ok(json!({ "ok": true, "detail": msg }))
                }
                "type" => {
                    let win = req_str(args, "window")?;
                    let text = req_str(args, "text")?;
                    let elem = opt_str(args, "element");
                    let msg = type_text(&win, elem.as_deref(), &text).map_err(|e| e.to_string())?;
                    Ok(json!({ "ok": true, "detail": msg }))
                }
                "click" => {
                    let x = args
                        .get("x")
                        .and_then(|v| v.as_i64())
                        .ok_or("Missing integer `x`")? as i32;
                    let y = args
                        .get("y")
                        .and_then(|v| v.as_i64())
                        .ok_or("Missing integer `y`")? as i32;
                    let double_click = args
                        .get("double_click")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    let right_click = args
                        .get("right_click")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    click_point(x, y, double_click, right_click).map_err(|e| e.to_string())?;
                    Ok(json!({ "ok": true, "x": x, "y": y }))
                }
                other => Err(format!(
                    "Unknown ui_action kind '{other}' (use invoke|type|click)"
                )),
            }
        }
        "winbelt_notify" => {
            let title = req_str(args, "title")?;
            let body = req_str(args, "body")?;
            send_notification(&title, &body).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true }))
        }
        "winbelt_doctor" => {
            let report = run_doctor();
            serde_json::to_value(report).map_err(|e| e.to_string())
        }
        other => Err(format!("Unknown tool: {other}")),
    }
}

fn req_str(args: &Value, key: &str) -> Result<String, String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_owned())
        .ok_or_else(|| format!("Missing required string argument `{key}`"))
}

fn opt_str(args: &Value, key: &str) -> Option<String> {
    args.get(key)
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| s.to_owned())
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "winbelt_exec",
            "description": "Execute a POSIX-style shell command natively on Windows with pure-Rust Unix/macOS builtins (grep, find, rm -rf, head, tail, cat, sed, lsof, kill, pbcopy, pbpaste, open), forced UTF-8 decoding, Win32 Job Object process-tree cleanup (zero zombie children), and automatic Restart Manager file-lock diagnostics.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "POSIX command or pipeline (supports &&, ||, ;, |, >, 2>&1, /dev/null, env vars)." },
                    "cwd": { "type": "string", "description": "Optional working directory." },
                    "timeout_ms": { "type": "integer", "description": "Hard timeout in milliseconds (default 120000). Kills entire process tree on timeout." },
                    "max_output_bytes": { "type": "integer", "minimum": 0, "default": 8388608, "description": "Combined terminal stdout and stderr limit. Check output_truncated." },
                    "max_memory_mb": { "type": "integer", "description": "Optional Job Object hard memory ceiling in MB." },
                    "env": { "type": "object", "additionalProperties": { "type": "string" }, "description": "Optional extra environment variables." }
                },
                "required": ["command"]
            }
        },
        {
            "name": "winbelt_sandbox_run",
            "description": "Run a command inside WinBelt's native Windows Seatbelt sandbox with Win32 Job Object resource caps, workspace write guard, optional read-only/clean-env/no-net modes, and a before/after filesystem mutation audit.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "type": "string", "description": "Command to execute inside the sandbox." },
                    "workspace": { "type": "string", "description": "Allowed workspace root directory (defaults to current directory)." },
                    "timeout_ms": { "type": "integer", "description": "Hard timeout in ms (default 60000)." },
                    "max_output_bytes": { "type": "integer", "minimum": 0, "default": 8388608, "description": "Combined terminal stdout and stderr limit. Check output_truncated." },
                    "max_memory_mb": { "type": "integer", "description": "Hard memory ceiling in MB (default 1024)." },
                    "max_processes": { "type": "integer", "description": "Max concurrent child processes (default 32)." },
                    "max_cpu_percent": { "type": "integer", "description": "Optional CPU hard cap 1..100." },
                    "read_only": { "type": "boolean", "description": "Deny all file mutations inside builtins/redirects." },
                    "clean_env": { "type": "boolean", "description": "Scrub host API keys and secrets from child env." },
                    "no_net": { "type": "boolean", "description": "Block outbound network (kernel-enforced when kernel_isolation is true)." },
                    "kernel_isolation": { "type": "boolean", "description": "Run inside a true Windows Kernel AppContainer with temporary workspace NTFS ACL and kernel socket blocking." },
                    "keep_acl": { "type": "boolean", "description": "Cache workspace AppContainer ACE across repeated runs (~35ms repeat start)." },
                    "snapshot": { "type": "boolean", "description": "Capture a rollback snapshot before running (undo via `winbelt rollback`)." },
                    "audit_changes": { "type": "boolean", "description": "Return created/modified/deleted workspace files (default true)." }
                },
                "required": ["command"]
            }
        },
        {
            "name": "winbelt_bg_start",
            "description": "Start a background dev server or watcher inside a native Win32 ConPTY (CreatePseudoConsole) with ANSI-stripped logs, optional port/regex readiness wait, and zero-zombie Job Object supervision.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "command": { "description": "Command string or argv array to run in ConPTY." },
                    "name": { "type": "string", "description": "Optional friendly session ID." },
                    "cwd": { "type": "string", "description": "Optional working directory." },
                    "wait_port": { "type": "integer", "description": "Wait until this local TCP/UDP port is listening." },
                    "wait_regex": { "type": "string", "description": "Wait until this regex appears in ANSI-stripped output." },
                    "wait_timeout_ms": { "type": "integer", "description": "Max readiness wait in ms (default 15000)." }
                },
                "required": ["command"]
            }
        },
        {
            "name": "winbelt_bg_logs",
            "description": "List active ConPTY background sessions (omit `id`) or fetch ANSI-stripped tail logs for a specific session `id`.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Session ID. Omit to list all sessions with live ports." },
                    "tail": { "type": "integer", "description": "Number of tail lines to return (default 80)." },
                    "raw": { "type": "boolean", "description": "Preserve raw ANSI escape codes." }
                }
            }
        },
        {
            "name": "winbelt_bg_send",
            "description": "Send interactive input or control keys (supports \\n, \\r, \\x03 Ctrl-C) into a running ConPTY background session via its Windows Named Pipe.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Session ID." },
                    "text": { "type": "string", "description": "Text or escape sequence to send." },
                    "enter": { "type": "boolean", "description": "Append Enter (CRLF) after text." }
                },
                "required": ["id", "text"]
            }
        },
        {
            "name": "winbelt_bg_stop",
            "description": "Cleanly stop one or all ConPTY background sessions and terminate their entire child process trees.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": { "type": "string", "description": "Session ID to stop." },
                    "all": { "type": "boolean", "description": "Stop all active sessions." }
                }
            }
        },
        {
            "name": "winbelt_find_lock",
            "description": "Diagnose Windows `os error 32` / Access Denied file locks using Win32 Restart Manager (RmGetList). Works on both single files and directories.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "File or directory path to inspect." },
                    "max_files": { "type": "integer", "description": "Max files to scan if path is a directory (default 256)." }
                },
                "required": ["path"]
            }
        },
        {
            "name": "winbelt_ports",
            "description": "Native millisecond equivalent of `lsof -i`: list TCP/UDP sockets with owning PID, process name, and executable path.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "port": { "type": "integer", "description": "Optional specific local port number to filter." },
                    "listening_only": { "type": "boolean", "description": "Show only LISTEN sockets (default true)." }
                }
            }
        },
        {
            "name": "winbelt_kill_tree",
            "description": "Cleanly terminate a process (by PID or listening port) along with all of its descendant child processes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "pid": { "type": "integer", "description": "Root PID to terminate." },
                    "port": { "type": "integer", "description": "Terminate all processes bound to this local port." }
                }
            }
        },
        {
            "name": "winbelt_clipboard_get",
            "description": "Read current UTF-8 text from the Windows clipboard (native pbpaste).",
            "inputSchema": { "type": "object", "properties": {} }
        },
        {
            "name": "winbelt_clipboard_set",
            "description": "Write UTF-8 text to the Windows clipboard (native pbcopy).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": { "type": "string", "description": "Text to copy to clipboard." }
                },
                "required": ["text"]
            }
        },
        {
            "name": "winbelt_windows_list",
            "description": "List visible desktop windows with HWND, title, process name, PID, bounds, and active/minimized state.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "include_invisible": { "type": "boolean", "description": "Include hidden/untitled windows (default false)." }
                }
            }
        },
        {
            "name": "winbelt_window_action",
            "description": "Control a desktop window by title substring, process name, PID (`pid:123`), or HWND (`0x...`): focus, minimize, maximize, restore, close, or move_resize.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window": { "type": "string", "description": "Window query (title substring, process name, HWND, or pid:N)." },
                    "action": { "type": "string", "enum": ["focus", "minimize", "maximize", "restore", "close", "move_resize"] },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "width": { "type": "integer" },
                    "height": { "type": "integer" }
                },
                "required": ["window", "action"]
            }
        },
        {
            "name": "winbelt_capture",
            "description": "Capture a background window (via Win32 PrintWindow without stealing focus) or the primary screen to a PNG file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window": { "type": "string", "description": "Optional window query. Omit to capture primary screen." },
                    "output_path": { "type": "string", "description": "Optional PNG destination path." }
                }
            }
        },
        {
            "name": "winbelt_ui_tree",
            "description": "Inspect the native Windows UI Automation (UIA3) semantic accessibility tree of a desktop window.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "window": { "type": "string", "description": "Window query (title, process name, HWND, or pid:N)." },
                    "depth": { "type": "integer", "description": "Max traversal depth (default 4)." },
                    "max_nodes": { "type": "integer", "description": "Max total nodes returned (default 200)." }
                },
                "required": ["window"]
            }
        },
        {
            "name": "winbelt_ui_action",
            "description": "Interact with native Windows UI controls via UIA3 (invoke button, set text value / type Unicode) or screen coordinates (click).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": { "type": "string", "enum": ["invoke", "type", "click"] },
                    "window": { "type": "string", "description": "Target window query (for invoke and type)." },
                    "element": { "type": "string", "description": "UI element name or AutomationId." },
                    "text": { "type": "string", "description": "Text to set/type." },
                    "x": { "type": "integer" },
                    "y": { "type": "integer" },
                    "double_click": { "type": "boolean" },
                    "right_click": { "type": "boolean" }
                },
                "required": ["kind"]
            }
        },
        {
            "name": "winbelt_notify",
            "description": "Display a native Windows desktop notification to alert the user when a long-running agent task completes.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "title": { "type": "string" },
                    "body": { "type": "string" }
                },
                "required": ["title", "body"]
            }
        },
        {
            "name": "winbelt_doctor",
            "description": "Audit Windows AI-agent readiness (LongPathsEnabled, Developer Mode, UTF-8 codepage, Git config, toolchain binaries, active dev ports).",
            "inputSchema": { "type": "object", "properties": {} }
        }
    ])
}

fn output_limit(args: &serde_json::Value) -> Result<usize, String> {
    match args.get("max_output_bytes") {
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| "Invalid max_output_bytes".into()),
        None => Ok(winbelt_shell::DEFAULT_OUTPUT_BYTES),
    }
}
