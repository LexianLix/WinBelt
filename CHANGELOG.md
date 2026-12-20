# Changelog

All notable changes to **WinBelt** are documented in this file.

## [0.4.0] - 2026-12-20

- Run pipeline stages concurrently over Windows anonymous pipes with kernel backpressure. Plain exec forwards output as it arrives. JSON and MCP return a single result.
- Limit combined stdout and stderr to 8 MiB by default across the script. Configure with --max-output-bytes or max_output_bytes. Check output_truncated before using captured output.
- Stream common filters, cancel producers when head has enough data and preserve binary bytes in plain cat, external pipes and file redirects.
- Pipeline stages now use independent working directories and environments. Single commands still persist cd and export. Pipelines accept up to 128 stages.
- Builtins that need their entire stdin reject more than 8 MiB. Streaming grep limits each line to 8 MiB.
- Add nine regression tests and a Windows benchmark for first-line latency, throughput, peak working set and bounded capture.

## [0.3.2] - 2026-12-20

- Share one execution deadline across command chains, pipelines and xargs. External commands time out with exit code 124.
- Open redirects before execution, preserve descriptor order and let failed opens participate in shell fallback. External-to-external pipes and redirects retain raw bytes.
- Emit JSON for CLI argument and runtime errors in JSON mode.
- Require one matching SHA256 checksum before extracting a release.
- Match TCP readiness to the session process tree, validate wait patterns before launch and explain startup failures.

## [0.3.1] - 2026-12-20

### Fixed

- Limit implicit rollback to the current directory. An explicit workspace must match the requested snapshot ID.
- Preserve untracked files when a snapshot is partial or predates completeness tracking. Check all backup files before restoring, and propagate restore and removal errors.
- Avoid overwriting snapshot directories created within the same second.

### Added

- Preview counts with `winbelt rollback --dry-run`. JSON reports include `dry_run` and `deletion_enabled`.

## [0.3.0] - 2026-12-20

### Added
- **Bidirectional Win32 ConPTY Input (`winbelt bg send` + `winbelt_bg_send` MCP tool)**:
  - Each ConPTY supervisor (`__bg-host`) exposes a Windows Named Pipe (`\\.\pipe\winbelt-bg-<id>`) so agents and users can send live text, Enter (`--enter`), or control keys (`\x03` Ctrl-C) into running dev servers or REPLs.
- **Fast Cached Kernel AppContainer (`--keep-acl` / `--revoke-acl`)**:
  - Checks existing DACL entries via `GetExplicitEntriesFromAclW` + `EqualSid` to skip redundant recursive `SetNamedSecurityInfoW` walks across repeated agent runs in large repositories.
- **Sandbox Rollback Snapshots (`winbelt box --snapshot` + `winbelt rollback`)**:
  - Captures lightweight pre-run workspace snapshots and restores modified/deleted files while removing newly created junk files in one command.
- **Claude Code / Cursor Native Hook Engine (`winbelt hook`)**:
  - `winbelt hook pre-tool`: guards against `~/.ssh`/`~/.aws`/`~/.gnupg` reads, `C:\Windows\System32` edits, and destructive root wipes.
  - `winbelt hook post-tool`: automatically detects `os error 32` / `EBUSY` / `Access Denied` / `EADDRINUSE` and injects live `RmGetList` lock-holder or port-owner diagnostics straight into the agent's context.
  - `winbelt hook install-claude`: safely backs up and configures `~/.claude/settings.json`.
- **Global Distribution & Visuals**:
  - One-line PowerShell installer (`install.ps1`) with SHA256 verification and PATH registration, WinGet manifest (`packaging/winget/WinBelt.yaml`), Scoop manifest (`packaging/scoop/winbelt.json`), and SVG hero comparison graphic (`assets/hero-compare.svg`).

## [0.2.0] - 2026-12-20

### Added
- True Windows Kernel AppContainer Seatbelt (`winbelt box --kernel`), native ConPTY background service manager (`winbelt bg`), unquoted POSIX globbing, pure-Rust `jq`/`diff`/`base64`/`xargs`/`stat`/`date`/`mktemp`, `winbelt doctor --fix`, and multi-client `winbelt setup --apply`.

## [0.1.0] - 2026-12-20

### Added
- Initial multi-crate release: POSIX native shell (`winbelt exec`), Job Object + Restricted Token sandbox (`winbelt box`), Restart Manager file-lock doctor (`winbelt lock`), IP Helper port radar (`winbelt ports`), windowless MCP proxy (`winbelt mcp-wrap`), Win32/UIA3 desktop control (`winbelt ctl`), and unified MCP stdio server (`winbelt mcp`).
