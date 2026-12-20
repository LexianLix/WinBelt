---
name: winbelt
description: Native Rust runtime, Windows Kernel Seatbelt sandbox (AppContainer + Job Objects), ConPTY background service manager, POSIX shell (glob/jq/diff/xargs), file-lock doctor, MCP proxy, and Win32/UIA3 desktop control for AI coding agents on Windows.
---

# WinBelt — Native Windows Runtime for AI Agents

Use `winbelt` (CLI or unified 17-tool MCP server) on Windows to achieve macOS-grade speed, safety, and ergonomics:

- **Fast POSIX execution (`winbelt exec` / `winbelt_exec`)**: Native `&&`, `||`, `;`, pipes, `/dev/null`, unquoted globs (`src/**/*.rs`), pure-Rust Unix/macOS builtins (`grep`, `find`, `rm -rf`, `head`, `tail`, `sed`, `jq`, `diff`, `base64`, `xargs`, `stat`, `date`, `mktemp`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`), forced UTF-8, and Win32 Job Object process-tree cleanup.
- **Windows Kernel Seatbelt (`winbelt box` / `winbelt_sandbox_run`)**: Win32 Job Object resource caps, workspace boundary guard, `--ro` / `--clean-env` / `--no-net`, before/after file diff audit, AND **`--kernel` (AppContainer)** for true Windows kernel-level filesystem + socket isolation.
- **ConPTY background dev servers (`winbelt bg` / `winbelt_bg_*`)**: Native `CreatePseudoConsole` supervision with ANSI-clean logs, `--wait-port` / `--wait-regex` readiness gates, and zero-zombie tree stop.
- **File-lock & port diagnostics (`winbelt lock`, `winbelt ports`)**: Win32 Restart Manager (`RmGetList`) lock diagnosis for `os error 32` / `Access Denied`, plus millisecond native TCP/UDP port-to-PID inspection.
- **Windowless MCP proxy (`winbelt mcp-wrap`)**: Wraps `.cmd`/`npx`/`uvx` MCP servers with `CREATE_NO_WINDOW`, CRLF/BOM sanitization, non-JSON stdout diversion, and zero-zombie Job Object cleanup.
- **Desktop control (`winbelt ctl`)**: Clipboard text/image, window list/focus/move, background `PrintWindow` capture, UIA3 semantic tree inspect/invoke/type, and native toast notifications.
- **Self-healing setup (`winbelt doctor --fix`, `winbelt setup --apply`)**: Auto-fixes safe Git/UTF-8 traps and auto-configures Claude Code, Cursor, Codex, Antigravity, Gemini CLI, and Windsurf with automatic backups.
