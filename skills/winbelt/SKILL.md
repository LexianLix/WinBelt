---
name: winbelt
description: Native Rust runtime, Windows Kernel Seatbelt sandbox (AppContainer + rollback snapshots), bidirectional ConPTY background service manager, POSIX shell (glob/jq/diff/xargs), Claude Code Hook engine, file-lock doctor, MCP proxy, and Win32/UIA3 desktop control for AI coding agents on Windows.
---

# WinBelt — Native Windows Runtime for AI Agents

Use `winbelt` (CLI or unified 18-tool MCP server) on Windows for macOS-grade speed, safety, and ergonomics:

- **Fast POSIX execution (`winbelt exec` / `winbelt_exec`)**: Native `&&`, `||`, `;`, pipes, `/dev/null`, unquoted globs (`src/**/*.rs`), pure-Rust builtins (`grep`, `find`, `jq`, `diff`, `base64`, `xargs`, `rm -rf`, `head`, `tail`, `sed`, `stat`, `date`, `mktemp`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`), forced UTF-8, and Win32 Job Object tree cleanup.
- **Windows Kernel Seatbelt & Rollback (`winbelt box` / `winbelt rollback` / `winbelt_sandbox_run`)**: Job Object caps, `--kernel` Windows AppContainer (kernel filesystem + socket isolation, `--keep-acl` fast repeat cache, `--revoke-acl`), `--ro` / `--clean-env` / `--no-net`, diff audit, and `--snapshot` + `winbelt rollback` undo.
- **Bidirectional ConPTY dev servers (`winbelt bg` / `winbelt_bg_*`)**: `bg start --wait-port/--wait-regex`, ANSI-clean `bg logs`, interactive Named Pipe input via `bg send`, and zero-zombie `bg stop`.
- **Claude Code / Cursor Hooks (`winbelt hook`)**: `pre-tool` safety guard + `post-tool` automatic `RmGetList` file-lock & `EADDRINUSE` port diagnosis (`winbelt hook install-claude`).
- **File-lock & port radar (`winbelt lock`, `winbelt ports`)**: Win32 Restart Manager (`RmGetList`) lock diagnosis for `os error 32`, plus millisecond native TCP/UDP port-to-PID inspection.
- **Windowless MCP proxy (`winbelt mcp-wrap`)**: Wraps `.cmd`/`npx`/`uvx` MCP servers with `CREATE_NO_WINDOW`, CRLF/BOM sanitization, non-JSON stdout diversion, and zero-zombie Job Object cleanup.
- **Desktop control (`winbelt ctl`)**: Clipboard text/image, window list/focus/move, background `PrintWindow` capture, UIA3 semantic tree inspect/invoke/type, and native toast notifications.
