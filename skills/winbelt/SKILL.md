---
name: winbelt
description: Native Rust runtime, Windows Seatbelt sandbox, POSIX shell, file-lock doctor, MCP proxy, and Win32/UIA3 desktop control for AI coding agents on Windows.
---

# WinBelt — Native Windows Runtime for AI Agents

Use `winbelt` (CLI or unified MCP server) on Windows to achieve macOS-grade speed, safety, and ergonomics:

- **Fast POSIX execution (`winbelt exec` / `winbelt_exec`)**: Native `&&`, `||`, `;`, pipes, `/dev/null`, pure-Rust Unix/macOS builtins (`grep`, `find`, `rm -rf`, `head`, `tail`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`), forced UTF-8, and Win32 Job Object process-tree cleanup.
- **Windows Seatbelt sandbox (`winbelt box` / `winbelt_sandbox_run`)**: Job Object memory/CPU/process/timeout caps, Win32 Restricted Token, workspace boundary guard, `--ro`, `--clean-env`, `--no-net`, and before/after file diff audit.
- **File-lock & port diagnostics (`winbelt lock`, `winbelt ports`)**: Win32 Restart Manager (`RmGetList`) lock diagnosis for `os error 32` / `Access Denied`, plus millisecond native TCP/UDP port-to-PID inspection.
- **Windowless MCP proxy (`winbelt mcp-wrap`)**: Wraps `.cmd`/`npx`/`uvx` MCP servers with `CREATE_NO_WINDOW`, CRLF/BOM sanitization, non-JSON stdout diversion, and zero-zombie Job Object cleanup.
- **Desktop control (`winbelt ctl`)**: Clipboard text/image, window list/focus/move, background `PrintWindow` capture, UIA3 semantic tree inspect/invoke/type, and native toast notifications.
