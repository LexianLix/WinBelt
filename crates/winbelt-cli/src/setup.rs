use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::PathBuf;
use winbelt_core::path::home_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetupOutput {
    pub winbelt_binary: String,
    pub mcp_snippet: serde_json::Value,
    pub mcp_wrap_example: serde_json::Value,
    pub installed_files: Vec<String>,
}

pub fn generate_skill_md() -> &'static str {
    r#"---
name: winbelt
description: Native Rust runtime, Windows Seatbelt sandbox, POSIX shell, file-lock doctor, MCP proxy, and Win32/UIA3 desktop control for AI coding agents on Windows. Use whenever running POSIX commands, diagnosing Windows os error 32 file locks, inspecting ports, sandboxing untrusted commands, wrapping noisy .cmd/npx MCP servers, or automating Windows desktop apps.
---

# WinBelt — Native Windows Runtime for AI Agents

When operating on Windows, prefer `winbelt` (CLI or MCP tools) over fragile PowerShell 5.1 pipelines or slow Git Bash shells:

## 1. Fast POSIX Commands & Forced UTF-8 (`winbelt exec` / `winbelt_exec`)
- Supports `&&`, `||`, `;`, pipes `|`, redirects `>`, `2>&1`, `/dev/null`, and inline `KEY=VAL` assignments natively.
- Built-in pure-Rust `grep`, `find`, `rm -rf`, `head`, `tail`, `cat`, `wc`, `sed`, `sort`, `uniq`, `which`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`.
- Forces end-to-end UTF-8 (no GBK/CP936 mojibake) and attaches every external child process to a Win32 Job Object (`KILL_ON_JOB_CLOSE`) so timeouts leave zero zombie processes.

## 2. File-Lock & Port Radar (`winbelt lock` / `winbelt ports`)
- Hit `os error 32` / `Access Denied` deleting `target/` or `node_modules/`?
  Run `winbelt lock <path> --json` (or `winbelt_find_lock`) to identify the exact locking PID and executable via Win32 Restart Manager (`RmGetList`), or `winbelt lock <path> --kill` to release it.
- Need `lsof -i :3000`? Run `winbelt ports 3000 --json` (or `winbelt ports 3000 --kill`).

## 3. Windows Seatbelt Sandbox (`winbelt box` / `winbelt_sandbox_run`)
- Run untrusted scripts or build steps with hard memory/CPU/process/timeout caps, Win32 Restricted Token privilege stripping, workspace write boundaries, `--clean-env`, `--no-net`, and automatic before/after file mutation audits:
  `winbelt box --workspace . --max-mem-mb 1024 --timeout 30000 "npm test"`

## 4. Windowless, Zombie-Free MCP Wrapper (`winbelt mcp-wrap`)
- Wrap any Windows `.cmd` / `npx` / `uvx` MCP server to eliminate flashing black console windows, fix CRLF/BOM/stdout banner crashes, and kill orphan child trees on editor exit:
  `winbelt mcp-wrap -- npx -y @modelcontextprotocol/server-filesystem .`

## 5. Desktop Semantic Control (`winbelt ctl` / `winbelt_ui_*`)
- Inspect windows (`winbelt ctl windows`), capture background windows without stealing focus (`winbelt ctl capture --window "Chrome" -o shot.png`), read UIA3 accessibility trees (`winbelt ctl ui tree --window "Notepad"`), invoke/type UI controls, read/write clipboard, and send native Windows completion notifications (`winbelt ctl notify "Done" "Tests passed"`).
"#
}

pub fn run_setup(install_skill: bool) -> anyhow::Result<SetupOutput> {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "winbelt".to_owned());

    let mcp_snippet = json!({
        "mcpServers": {
            "winbelt": {
                "command": exe,
                "args": ["mcp"]
            }
        }
    });

    let mcp_wrap_example = json!({
        "mcpServers": {
            "example-npx-server": {
                "command": exe,
                "args": ["mcp-wrap", "--", "npx", "-y", "@modelcontextprotocol/server-everything"]
            }
        }
    });

    let mut installed_files = Vec::new();
    if install_skill && let Some(home) = home_dir() {
        let skill_dir: PathBuf = home.join(".agents").join("skills").join("winbelt");
        std::fs::create_dir_all(&skill_dir)?;
        let skill_path = skill_dir.join("SKILL.md");
        std::fs::write(&skill_path, generate_skill_md())?;
        installed_files.push(skill_path.display().to_string());
    }

    Ok(SetupOutput {
        winbelt_binary: exe,
        mcp_snippet,
        mcp_wrap_example,
        installed_files,
    })
}
