use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use winbelt_core::path::home_dir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClientPatchAction {
    pub client: String,
    pub path: String,
    pub status: String, // "updated" | "already_configured" | "would_update" | "not_detected" | "error"
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetupOutput {
    pub winbelt_binary: String,
    pub mcp_snippet: Value,
    pub mcp_wrap_example: Value,
    pub installed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub client_actions: Vec<ClientPatchAction>,
}

pub fn generate_skill_md() -> &'static str {
    r#"---
name: winbelt
description: Native Rust runtime, Windows Kernel Seatbelt sandbox (AppContainer + Job Objects), ConPTY background service manager, POSIX shell (with glob/jq/diff/xargs), file-lock doctor, MCP proxy, and Win32/UIA3 desktop control for AI coding agents on Windows.
---

# WinBelt — Native Windows Runtime for AI Agents

When operating on Windows, prefer `winbelt` (CLI or MCP tools) over fragile PowerShell 5.1 pipelines or slow Git Bash shells:

## 1. Fast POSIX Commands & Forced UTF-8 (`winbelt exec` / `winbelt_exec`)
- Supports `&&`, `||`, `;`, pipes `|`, redirects `>`, `2>&1`, `/dev/null`, unquoted globs (`src/**/*.rs`), and inline `KEY=VAL` assignments natively.
- Built-in pure-Rust `grep`, `find`, `rm -rf`, `head`, `tail`, `cat`, `wc`, `sed`, `sort`, `uniq`, `jq`, `diff`, `base64`, `xargs`, `stat`, `date`, `mktemp`, `which`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`.
- Forces end-to-end UTF-8 (no GBK/CP936 mojibake) and attaches every external child process to a Win32 Job Object (`KILL_ON_JOB_CLOSE`) so timeouts leave zero zombie processes.

## 2. True Windows Kernel Seatbelt Sandbox (`winbelt box` / `winbelt_sandbox_run`)
- Default mode: Win32 Job Object caps + workspace write guard + `--ro` / `--clean-env` / `--no-net` + before/after file diff audit.
- Kernel AppContainer mode (`--kernel`): enforces **Windows kernel-level** filesystem isolation (blocks reading `~/.ssh`, `~/.aws`, or writing outside `--workspace`) AND kernel-level network blocking (`--no-net` passes 0 capabilities so `socket()` is denied by the OS!).

## 3. Native ConPTY Background Dev Servers (`winbelt bg` / `winbelt_bg_*`)
- Launch dev servers inside Win32 PseudoConsole (`CreatePseudoConsole`) with ANSI-stripped logs, readiness wait (`--wait-port 3000` or `--wait-regex`), and zero-zombie tree cleanup:
  - `winbelt bg start --name api --wait-port 3000 -- npm run dev`
  - `winbelt bg logs api --tail 80`
  - `winbelt bg stop api`

## 4. File-Lock & Port Radar (`winbelt lock` / `winbelt ports`)
- Hit `os error 32` / `Access Denied` deleting `target/` or `node_modules/`?
  Run `winbelt lock <path> --json` (or `winbelt lock <path> --kill`) using Win32 Restart Manager (`RmGetList`).
- Need `lsof -i :3000`? Run `winbelt ports 3000 --json` (or `winbelt ports 3000 --kill`).

## 5. Windowless, Zombie-Free MCP Wrapper (`winbelt mcp-wrap`)
- Wrap any Windows `.cmd` / `npx` / `uvx` MCP server to eliminate flashing black console windows, fix CRLF/BOM/stdout banner crashes, and kill orphan child trees on editor exit.

## 6. Desktop Semantic Control (`winbelt ctl` / `winbelt_ui_*`)
- Windows list/focus/move, background `PrintWindow` PNG capture, UIA3 accessibility tree inspect/invoke/type, clipboard text/image, and native Windows desktop toast notifications.
"#
}

pub fn run_setup(
    install_skill: bool,
    apply: bool,
    target: &str,
    dry_run: bool,
) -> anyhow::Result<SetupOutput> {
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
    if (install_skill || apply)
        && let Some(home) = home_dir()
    {
        let skill_dir = home.join(".agents").join("skills").join("winbelt");
        let skill_path = skill_dir.join("SKILL.md");
        if dry_run {
            installed_files.push(format!("(dry-run) {}", skill_path.display()));
        } else {
            fs::create_dir_all(&skill_dir)?;
            fs::write(&skill_path, generate_skill_md())?;
            installed_files.push(skill_path.display().to_string());
        }
    }

    let mut client_actions = Vec::new();
    if apply && let Some(home) = home_dir() {
        let explicit = target != "all";
        let targets: Vec<(&str, PathBuf, bool)> = vec![
            ("claude", home.join(".claude.json"), false),
            ("cursor", home.join(".cursor").join("mcp.json"), false),
            ("gemini", home.join(".gemini").join("settings.json"), false),
            (
                "antigravity",
                home.join(".gemini")
                    .join("antigravity")
                    .join("mcp_config.json"),
                false,
            ),
            (
                "windsurf",
                home.join(".codeium")
                    .join("windsurf")
                    .join("mcp_config.json"),
                false,
            ),
            ("codex", home.join(".codex").join("config.toml"), true),
        ];

        for (name, path, is_toml) in targets {
            if explicit && !target.eq_ignore_ascii_case(name) {
                continue;
            }
            let parent_exists = path.parent().map(|p| p.is_dir()).unwrap_or(false);
            let detected = path.is_file() || (parent_exists && name != "claude");
            if !detected && !explicit {
                client_actions.push(ClientPatchAction {
                    client: name.to_owned(),
                    path: path.display().to_string(),
                    status: "not_detected".to_owned(),
                    backup: None,
                    detail: None,
                });
                continue;
            }

            let action = if is_toml {
                patch_codex_toml(name, &path, &exe, dry_run)
            } else {
                patch_json_mcp_config(name, &path, &exe, dry_run)
            };
            client_actions.push(action);
        }
    }

    Ok(SetupOutput {
        winbelt_binary: exe,
        mcp_snippet,
        mcp_wrap_example,
        installed_files,
        client_actions,
    })
}

fn patch_json_mcp_config(client: &str, path: &Path, exe: &str, dry_run: bool) -> ClientPatchAction {
    let mut root: Value = if path.is_file() {
        match fs::read_to_string(path).and_then(|s| {
            serde_json::from_str::<Value>(&s)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
        }) {
            Ok(v) if v.is_object() => v,
            Ok(_) => json!({}),
            Err(e) => {
                return ClientPatchAction {
                    client: client.to_owned(),
                    path: path.display().to_string(),
                    status: "error".to_owned(),
                    backup: None,
                    detail: Some(format!("Invalid existing JSON: {e}")),
                };
            }
        }
    } else {
        json!({})
    };

    let already = root
        .get("mcpServers")
        .and_then(|m| m.get("winbelt"))
        .and_then(|w| w.get("command"))
        .and_then(|c| c.as_str())
        == Some(exe);
    if already {
        return ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "already_configured".to_owned(),
            backup: None,
            detail: None,
        };
    }

    if dry_run {
        return ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "would_update".to_owned(),
            backup: None,
            detail: Some("Would merge mcpServers.winbelt entry".to_owned()),
        };
    }

    let obj = root.as_object_mut().unwrap();
    let servers = obj.entry("mcpServers").or_insert_with(|| json!({}));
    if !servers.is_object() {
        *servers = json!({});
    }
    servers.as_object_mut().unwrap().insert(
        "winbelt".to_owned(),
        json!({
            "command": exe,
            "args": ["mcp"]
        }),
    );

    let backup = backup_file_if_exists(path);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match serde_json::to_string_pretty(&root)
        .and_then(|s| fs::write(path, s).map_err(serde_json::Error::io))
    {
        Ok(()) => ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "updated".to_owned(),
            backup,
            detail: None,
        },
        Err(e) => ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "error".to_owned(),
            backup,
            detail: Some(e.to_string()),
        },
    }
}

fn patch_codex_toml(client: &str, path: &Path, exe: &str, dry_run: bool) -> ClientPatchAction {
    let existing = fs::read_to_string(path).unwrap_or_default();
    if existing.contains("[mcp_servers.winbelt]") {
        return ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "already_configured".to_owned(),
            backup: None,
            detail: None,
        };
    }
    if dry_run {
        return ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "would_update".to_owned(),
            backup: None,
            detail: Some("Would append [mcp_servers.winbelt] TOML section".to_owned()),
        };
    }

    let escaped_exe = exe.replace('\\', "\\\\");
    let block = format!("\n[mcp_servers.winbelt]\ncommand = \"{escaped_exe}\"\nargs = [\"mcp\"]\n");
    let backup = backup_file_if_exists(path);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match fs::write(path, format!("{existing}{block}")) {
        Ok(()) => ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "updated".to_owned(),
            backup,
            detail: None,
        },
        Err(e) => ClientPatchAction {
            client: client.to_owned(),
            path: path.display().to_string(),
            status: "error".to_owned(),
            backup,
            detail: Some(e.to_string()),
        },
    }
}

fn backup_file_if_exists(path: &Path) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    let bak = PathBuf::from(format!("{}.winbelt.bak", path.display()));
    if fs::copy(path, &bak).is_ok() {
        Some(bak.display().to_string())
    } else {
        None
    }
}
