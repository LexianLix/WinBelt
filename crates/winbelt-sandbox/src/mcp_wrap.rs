use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use winbelt_core::encoding::utf8_env_overrides;
use winbelt_core::job::{JobLimits, ProcessJob};
use winbelt_core::{Result, WinBeltError};
use winbelt_shell::builtins::resolve_executable;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Windowless, CRLF-sanitized, zombie-free MCP stdio proxy for Windows.
///
/// Fixes the four biggest Windows MCP server breakages in Cursor, Claude Code, Codex,
/// Windsurf, and Antigravity:
/// 1. Transparently resolves `.cmd`/`.bat` shims (`npx`, `uvx`, `pnpx`) without needing `cmd /c` manually.
/// 2. Spawns with `CREATE_NO_WINDOW` so zero black console windows flash on startup.
/// 3. Strips UTF-8 BOM, converts `\r\n` -> `\n`, and diverts accidental non-JSON banner stdout lines
///    to `stderr` so strict JSON-RPC clients never disconnect.
/// 4. Binds the entire child server tree to a Win32 Job Object (`KILL_ON_JOB_CLOSE`) so disconnecting
///    the editor kills every child Node/Python MCP process immediately (0 zombies).
pub fn run_mcp_wrap(
    program: &str,
    args: &[String],
    cwd: Option<&Path>,
    strict_json_filter: bool,
) -> Result<i32> {
    let empty_env = BTreeMap::new();
    let resolved = resolve_executable(program, &empty_env).ok_or_else(|| {
        WinBeltError::Message(format!("mcp-wrap: executable not found on PATH: {program}"))
    })?;

    let ext = resolved
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();

    let mut command = if ext == "cmd" || ext == "bat" {
        let mut c = Command::new("cmd.exe");
        c.arg("/D").arg("/S").arg("/C").arg(&resolved);
        c.args(args);
        c
    } else {
        let mut c = Command::new(&resolved);
        c.args(args);
        c
    };

    if let Some(dir) = cwd {
        command.current_dir(dir);
    }

    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .creation_flags(CREATE_NO_WINDOW);

    for (k, v) in utf8_env_overrides() {
        command.env(k, v);
    }
    command.env("NO_COLOR", "1");
    command.env("NPM_CONFIG_UPDATE_NOTIFIER", "false");
    command.env("NPM_CONFIG_FUND", "false");
    command.env("NPM_CONFIG_AUDIT", "false");

    let job = ProcessJob::new(&JobLimits::default())?;
    let mut child = command.spawn()?;
    let _ = job.assign_raw_handle(child.as_raw_handle());

    let mut child_stdin = child.stdin.take();
    let child_stdout = child.stdout.take();

    // Pump parent stdin -> child stdin (normalized LF); when parent closes stdin, close child stdin!
    let stdin_pump = std::thread::spawn(move || {
        let stdin = std::io::stdin();
        let mut reader = BufReader::new(stdin.lock());
        let mut line = String::new();
        while let Ok(n) = reader.read_line(&mut line) {
            if n == 0 {
                break;
            }
            if let Some(ref mut w) = child_stdin {
                let clean = line.replace("\r\n", "\n");
                if w.write_all(clean.as_bytes()).is_err() {
                    break;
                }
                let _ = w.flush();
            }
            line.clear();
        }
        drop(child_stdin);
    });

    // Pump child stdout -> parent stdout (strip BOM + CRLF -> LF + divert stray non-JSON banners)
    let stdout_pump = std::thread::spawn(move || {
        let Some(out_pipe) = child_stdout else {
            return;
        };
        let mut reader = BufReader::new(out_pipe);
        let stdout = std::io::stdout();
        let mut out_lock = stdout.lock();
        let stderr = std::io::stderr();
        let mut buf = Vec::new();
        while let Ok(n) = reader.read_until(b'\n', &mut buf) {
            if n == 0 {
                break;
            }
            let slice = buf.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&buf);
            let text = String::from_utf8_lossy(slice);
            let clean = text.trim_end_matches(&['\r', '\n'][..]);

            if strict_json_filter && !clean.is_empty() {
                let trimmed = clean.trim_start();
                if !trimmed.starts_with('{') && !trimmed.starts_with('[') {
                    // Divert stray startup logs (dotenv, npm notice, etc.) to stderr so JSON-RPC stays intact!
                    let mut err_lock = stderr.lock();
                    let _ = writeln!(err_lock, "[winbelt mcp-wrap diverted stdout] {clean}");
                    buf.clear();
                    continue;
                }
            }

            if writeln!(out_lock, "{clean}").is_err() {
                break;
            }
            let _ = out_lock.flush();
            buf.clear();
        }
    });

    let status = child.wait()?;
    let _ = job.terminate(status.code().unwrap_or(0) as u32);
    drop(job);
    let _ = stdout_pump.join();
    drop(stdin_pump); // stdin may still block on interactive terminal; exit cleanly

    Ok(status.code().unwrap_or(0))
}
