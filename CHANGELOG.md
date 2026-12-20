# Changelog

All notable changes to **WinBelt** are documented in this file.

## [0.1.0] - 2026-12-20

### Added
- **POSIX-Friendly Native Shell (`winbelt exec`)**: Pure-Rust POSIX command parser (`&&`, `||`, `;`, pipes, redirections, `/dev/null`, `$VAR` expansion, inline env assignments) + built-in Unix & macOS parity commands (`grep`, `find`, `rm -rf`, `head`, `tail`, `cat`, `wc`, `sort`, `uniq`, `cut`, `tr`, `sed`, `tee`, `ls`, `mkdir`, `cp`, `mv`, `which`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`).
- **End-to-End UTF-8 & Zero-Zombie Guarantee**: Forced UTF-8 decoding (with lossless GB18030/CP936 & Windows-1252 fallback) and Win32 Job Objects (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on every spawned command tree.
- **Native Windows Seatbelt Sandbox (`winbelt box`)**: Win32 Job Object memory/CPU/process/timeout caps, Win32 `CreateRestrictedToken` (`DISABLE_MAX_PRIVILEGE | LUA_TOKEN`), workspace write guard, `--ro`, `--clean-env`, `--no-net`, and automatic before/after file mutation audit.
- **File-Lock & Port Radar (`winbelt lock`, `winbelt ports`, `winbelt kill`)**: Instant Win32 Restart Manager (`RmGetList`) file/folder lock investigator (auto-triggered on `rm` lock errors too) + native IP Helper TCP/UDP socket radar.
- **Windowless MCP Stdio Proxy (`winbelt mcp-wrap`)**: Eliminates flashing `.cmd`/`npx`/`uvx` console windows, strips BOM/CRLF, diverts accidental non-JSON stdout banners to stderr, and guarantees zero orphan MCP child trees.
- **AppleScript for Windows (`winbelt ctl`)**: Native Win32/UIA3 clipboard (text + PNG image), window management, background `PrintWindow` PNG capture, UIA3 accessibility tree inspection & invoke/type actions, and native desktop toast notifications.
- **Unified MCP Stdio Server (`winbelt mcp`)**: 14 structured JSON-RPC 2.0 tools ready for Claude Code, Codex, Cursor, Antigravity, Gemini CLI, and Windsurf, plus `winbelt doctor` and `winbelt setup --install-skill`.
