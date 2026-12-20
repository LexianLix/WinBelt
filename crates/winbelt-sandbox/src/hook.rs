use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use winbelt_core::lock::find_file_locks;
use winbelt_core::path::home_dir;
use winbelt_core::process::list_ports;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HookInstallResult {
    pub path: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backup: Option<String>,
}

/// Evaluate a Claude Code / Cursor `PreToolUse` JSON payload and return a structured Hook response.
///
/// Blocks catastrophic deletions, system-directory mutations, and credential theft (`~/.ssh`,
/// `~/.aws`, `~/.gnupg`, `C:\Windows\System32`) while staying completely silent on safe commands.
pub fn evaluate_pre_tool(payload: &Value) -> Value {
    let tool_input = payload.get("tool_input").unwrap_or(&Value::Null);
    let cmd = tool_input
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let file_path = tool_input
        .get("file_path")
        .or_else(|| tool_input.get("path"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    let combined = format!("{cmd} {file_path}");
    let lower = combined.to_ascii_lowercase();

    // 1. Sensitive credential directories / key files
    let secret_markers = [
        "/.ssh/",
        "\\.ssh\\",
        "/.aws/",
        "\\.aws\\",
        "/.gnupg/",
        "\\.gnupg\\",
        "/.kube/config",
        "\\.kube\\config",
        "id_rsa",
        "id_ed25519",
    ];
    for marker in secret_markers {
        if lower.contains(marker) {
            return deny_pre_tool(&format!(
                "[WinBelt Guard] Blocked access to sensitive credential path matching '{marker}'. Run with explicit user confirmation if truly intended."
            ));
        }
    }

    // 2. Catastrophic root / system drive wipes
    let wipe_re = Regex::new(
        r#"(?i)(?:rm\s+-[a-z]*r[a-z]*f[a-z]*|rm\s+-[a-z]*f[a-z]*r[a-z]*|rd\s+/s|rmdir\s+/s|remove-item[^\n]*-recurse)\s+['"]?(?:/\s*$|c:\\\s*$|c:/\s*$|c:\\windows|c:/windows|%systemroot%|%userprofile%\s*$)"#,
    )
    .unwrap();
    if wipe_re.is_match(cmd.trim()) {
        return deny_pre_tool(
            "[WinBelt Guard] Blocked catastrophic recursive deletion targeting a drive root, Windows system directory, or user profile root.",
        );
    }

    if lower.contains("format c:") || lower.contains("diskpart") {
        return deny_pre_tool("[WinBelt Guard] Blocked destructive disk formatting command.");
    }

    // 3. System32 file edits
    if file_path
        .to_ascii_lowercase()
        .contains(r"c:\windows\system32")
    {
        return deny_pre_tool(
            "[WinBelt Guard] Blocked direct modification inside C:\\Windows\\System32.",
        );
    }

    json!({})
}

fn deny_pre_tool(reason: &str) -> Value {
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason
        }
    })
}

/// Evaluate a `PostToolUse` JSON payload and automatically diagnose Windows file locks (`os error 32`
/// / `Access Denied` / `EBUSY`) or port conflicts (`EADDRINUSE` / `10048`), returning actionable
/// `additionalContext` straight into the AI agent's context window.
pub fn evaluate_post_tool(payload: &Value) -> Value {
    let tool_input = payload.get("tool_input").unwrap_or(&Value::Null);
    let response_text = extract_response_text(payload.get("tool_response"));
    if response_text.is_empty() {
        return json!({});
    }

    let lower = response_text.to_ascii_lowercase();
    let mut notes = Vec::new();

    // 1. Auto-diagnose Windows file lock errors via Win32 Restart Manager (`RmGetList`)
    let looks_like_lock = lower.contains("os error 32")
        || lower.contains("being used by another process")
        || lower.contains("sharing violation")
        || lower.contains("ebusy")
        || lower.contains("access is denied")
        || lower.contains("os error 5");

    if looks_like_lock
        && let Some(candidate) = extract_candidate_path(tool_input, &response_text)
        && candidate.exists()
        && let Ok(holders) = find_file_locks(&candidate, 128)
        && !holders.is_empty()
    {
        let summary: Vec<String> = holders
            .iter()
            .map(|h| {
                format!(
                    "PID {} ({}{})",
                    h.pid,
                    h.name,
                    h.executable
                        .as_deref()
                        .map(|e| format!(" — {e}"))
                        .unwrap_or_default()
                )
            })
            .collect();
        notes.push(format!(
            "[WinBelt Auto-Diagnosis] '{}' is locked by: {}. Release with: winbelt lock \"{}\" --kill",
            candidate.display(),
            summary.join("; "),
            candidate.display()
        ));
    }

    // 2. Auto-diagnose port conflicts via native IP Helper (`list_ports`)
    let looks_like_port = lower.contains("eaddrinuse")
        || lower.contains("address already in use")
        || lower.contains("os error 10048")
        || lower.contains("only one usage of each socket address");

    if looks_like_port
        && let Some(port) = extract_port_number(&response_text)
        && let Ok(entries) = list_ports(Some(port), false)
        && !entries.is_empty()
    {
        let owners: Vec<String> = entries
            .iter()
            .map(|e| format!("PID {} ({})", e.pid, e.process_name))
            .collect();
        notes.push(format!(
            "[WinBelt Auto-Diagnosis] Port {port} is occupied by: {}. Free it with: winbelt ports {port} --kill",
            owners.join(", ")
        ));
    }

    if notes.is_empty() {
        return json!({});
    }

    json!({
        "hookSpecificOutput": {
            "hookEventName": "PostToolUse",
            "additionalContext": notes.join("\n")
        }
    })
}

fn extract_response_text(val: Option<&Value>) -> String {
    let Some(v) = val else {
        return String::new();
    };
    match v {
        Value::String(s) => s.clone(),
        Value::Object(map) => {
            let mut parts = Vec::new();
            for key in ["stderr", "stdout", "error", "content", "output", "message"] {
                if let Some(item) = map.get(key) {
                    if let Some(s) = item.as_str() {
                        parts.push(s.to_owned());
                    } else {
                        parts.push(item.to_string());
                    }
                }
            }
            parts.join("\n")
        }
        other => other.to_string(),
    }
}

fn extract_candidate_path(tool_input: &Value, response_text: &str) -> Option<PathBuf> {
    for key in ["file_path", "path", "target"] {
        if let Some(s) = tool_input.get(key).and_then(|v| v.as_str()) {
            let p = PathBuf::from(s);
            if p.exists() {
                return Some(p);
            }
        }
    }

    // Extract Windows absolute paths like `C:\foo\bar.exe` or `D:\project\target` from error text
    let win_path_re = Regex::new(r#"[A-Za-z]:\\[^\s'"<>|*?]+"#).unwrap();
    for m in win_path_re.find_iter(response_text) {
        let cleaned = m.as_str().trim_end_matches(&['.', ',', ':', ';', ')'][..]);
        let p = PathBuf::from(cleaned);
        if p.exists() {
            return Some(p);
        }
    }
    None
}

fn extract_port_number(text: &str) -> Option<u16> {
    let re = Regex::new(r"(?i)(?:port\s+|:)(\d{2,5})\b").unwrap();
    for cap in re.captures_iter(text) {
        if let Some(m) = cap.get(1)
            && let Ok(p) = m.as_str().parse::<u16>()
            && p >= 80
        {
            return Some(p);
        }
    }
    None
}

/// Install `PreToolUse` and `PostToolUse` WinBelt hooks into `~/.claude/settings.json` safely with backup.
pub fn install_claude_hooks(exe_path: &str, dry_run: bool) -> HookInstallResult {
    let Some(home) = home_dir() else {
        return HookInstallResult {
            path: String::new(),
            status: "error: home directory not found".to_owned(),
            backup: None,
        };
    };
    let path = home.join(".claude").join("settings.json");
    let mut root: Value = if path.is_file() {
        fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .filter(|v: &Value| v.is_object())
            .unwrap_or_else(|| json!({}))
    } else {
        json!({})
    };

    let pre_cmd = format!("\"{exe_path}\" hook pre-tool");
    let post_cmd = format!("\"{exe_path}\" hook post-tool");

    let already =
        root.to_string().contains("hook pre-tool") && root.to_string().contains("hook post-tool");
    if already {
        return HookInstallResult {
            path: path.display().to_string(),
            status: "already_configured".to_owned(),
            backup: None,
        };
    }

    if dry_run {
        return HookInstallResult {
            path: path.display().to_string(),
            status: "would_update".to_owned(),
            backup: None,
        };
    }

    let hooks = root
        .as_object_mut()
        .unwrap()
        .entry("hooks")
        .or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let hooks_obj = hooks.as_object_mut().unwrap();

    append_hook_entry(hooks_obj, "PreToolUse", "Bash|Edit|Write", &pre_cmd);
    append_hook_entry(hooks_obj, "PostToolUse", "Bash|Edit|Write", &post_cmd);

    let backup = if path.is_file() {
        let bak = PathBuf::from(format!("{}.winbelt.bak", path.display()));
        fs::copy(&path, &bak)
            .ok()
            .map(|_| bak.display().to_string())
    } else {
        None
    };

    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    match serde_json::to_string_pretty(&root)
        .and_then(|s| fs::write(&path, s).map_err(serde_json::Error::io))
    {
        Ok(()) => HookInstallResult {
            path: path.display().to_string(),
            status: "updated".to_owned(),
            backup,
        },
        Err(e) => HookInstallResult {
            path: path.display().to_string(),
            status: format!("error: {e}"),
            backup,
        },
    }
}

fn append_hook_entry(
    hooks_obj: &mut serde_json::Map<String, Value>,
    event: &str,
    matcher: &str,
    command: &str,
) {
    let arr = hooks_obj.entry(event).or_insert_with(|| json!([]));
    if !arr.is_array() {
        *arr = json!([]);
    }
    arr.as_array_mut().unwrap().push(json!({
        "matcher": matcher,
        "hooks": [
            {
                "type": "command",
                "command": command
            }
        ]
    }));
}

pub fn ensure_parent(path: &Path) {
    if let Some(p) = path.parent() {
        let _ = fs::create_dir_all(p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::OpenOptions;
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;

    #[test]
    fn pre_tool_blocks_ssh_and_root_wipe_and_allows_safe_cmd() {
        let deny_ssh = evaluate_pre_tool(&json!({
            "tool_name": "Bash",
            "tool_input": { "command": "cat ~/.ssh/id_rsa" }
        }));
        assert_eq!(deny_ssh["hookSpecificOutput"]["permissionDecision"], "deny");

        let deny_wipe = evaluate_pre_tool(&json!({
            "tool_name": "Bash",
            "tool_input": { "command": "rm -rf C:\\Windows" }
        }));
        assert_eq!(
            deny_wipe["hookSpecificOutput"]["permissionDecision"],
            "deny"
        );

        let allow = evaluate_pre_tool(&json!({
            "tool_name": "Bash",
            "tool_input": { "command": "cargo test --workspace" }
        }));
        assert_eq!(allow, json!({}));
    }

    #[test]
    fn post_tool_auto_diagnoses_live_file_lock() {
        let dir = std::env::temp_dir().join(format!("winbelt_hook_test_{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let file = dir.join("locked_by_test.tmp");
        let mut f = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .share_mode(0)
            .open(&file)
            .unwrap();
        writeln!(f, "busy").unwrap();

        let resp = evaluate_post_tool(&json!({
            "tool_name": "Bash",
            "tool_input": { "file_path": file.display().to_string() },
            "tool_response": { "stderr": "Error: The process cannot access the file because it is being used by another process. (os error 32)" }
        }));

        let ctx = resp["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .expect("expected auto-diagnosis context");
        assert!(ctx.contains(&std::process::id().to_string()), "got: {ctx}");

        drop(f);
        let _ = fs::remove_dir_all(&dir);
    }
}
