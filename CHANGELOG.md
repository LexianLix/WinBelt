# Changelog

All notable changes to **WinBelt** are documented in this file.

## [0.2.0] - 2026-12-20

### Added
- **True Windows Kernel Seatbelt (`winbelt box --kernel` / AppContainer)**:
  - Launches child processes inside a native Windows **AppContainer** (`CreateAppContainerProfile` + `PROC_THREAD_ATTRIBUTE_SECURITY_CAPABILITIES`) with zero Admin privileges required.
  - Grants temporary NTFS ACL access **only** to `--workspace` and isolated temp staging (revoked cleanly via RAII guard on exit), blocking reads of `~/.ssh`, `~/.aws`, and writes outside the workspace at the Windows kernel layer.
  - Enforces **kernel-level network blocking** (`--no-net` passes 0 capabilities so even raw `socket()` calls fail with `WSAEACCES`), combined with Win32 Job Object memory/CPU/process/timeout caps.
- **Native Win32 ConPTY Background Service Manager (`winbelt bg`)**:
  - `winbelt bg start --name <id> --wait-port <PORT> --wait-regex <PAT> -- <cmd...>` runs dev servers inside native `CreatePseudoConsole` with automatic VT100/ANSI log stripping, readiness gating, and zero-zombie Job Object supervision.
  - `winbelt bg list`, `winbelt bg logs <id>`, and `winbelt bg stop <id|--all>` exposed via CLI and **3 new MCP tools** (`winbelt_bg_start`, `winbelt_bg_logs`, `winbelt_bg_stop` — 17 total tools).
- **POSIX Shell Upgrades (`winbelt exec`)**:
  - Unquoted POSIX glob expansion (`*`, `?`, `**`) preserving quoted literals (`"*.rs"`).
  - New pure-Rust builtins: `jq` (JSON path/array/pipe queries, `-r`, `-c`, `-e`, `keys`, `length`, `type`), `diff` (`-u`, `-q`), `base64` (`-d`), `xargs` (`-I`, `-n`, `-r`), `stat`, `date`, `mktemp`.
- **Self-Healing Diagnostics & Multi-Client Auto-Setup**:
  - `winbelt doctor --fix` automatically fixes safe user-scope Git/UTF-8 traps (`core.longpaths`, `core.autocrlf`, `core.quotepath`).
  - `winbelt setup --apply [--target all|claude|cursor|codex|antigravity|gemini|windsurf] [--dry-run]` backs up existing configs and merges the `winbelt` MCP server entry + installs `SKILL.md`.

## [0.1.0] - 2026-12-20

### Added
- Initial multi-crate release: POSIX native shell (`winbelt exec`), Job Object + Restricted Token sandbox (`winbelt box`), Restart Manager file-lock doctor (`winbelt lock`), IP Helper port radar (`winbelt ports`), windowless MCP proxy (`winbelt mcp-wrap`), Win32/UIA3 desktop control (`winbelt ctl`), and unified MCP stdio server (`winbelt mcp`).
