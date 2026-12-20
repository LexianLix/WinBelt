<div align="center">

# WinBelt

**The native Windows execution runtime for AI agents.**

[![CI](https://img.shields.io/github/actions/workflow/status/LexianLix/WinBelt/ci.yml?branch=main&style=flat-square)](https://github.com/LexianLix/WinBelt/actions)
[![Crates.io](https://img.shields.io/crates/v/winbelt?style=flat-square&color=0A84FF)](https://crates.io/crates/winbelt)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=flat-square)](https://github.com/LexianLix/WinBelt)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange?style=flat-square)](https://www.rust-lang.org/)

English | [简体中文](README.zh-CN.md)

<br/>

<img src="assets/hero-compare.svg" alt="Vanilla Windows vs WinBelt comparison" width="900" />

</div>

---

## Why WinBelt?

AI coding agents (Claude Code, Codex, Cursor, Antigravity, Gemini CLI, Windsurf) feel effortless on macOS and Linux — and brittle on Windows. **WinBelt** gives Windows AI agents a single **~2.74 MiB** zero-dependency Rust runtime built around **three core pillars**:

| Pillar | What it solves on Windows | Key commands |
|---|---|---|
| **1. Run** | PowerShell 5.1 breaks `&&`/`/dev/null`, Git Bash adds cold-start lag, legacy tools emit GBK mojibake & CRLF drift | `winbelt exec` (POSIX shell, globs, pure-Rust `grep`/`jq`/`diff`/`xargs`/`rm -rf`/`lsof`, forced UTF-8) |
| **2. Isolate** | No lightweight OS sandbox on Windows; runaway agent edits have no instant undo | `winbelt box --kernel --no-net` (Windows Kernel **AppContainer** + Job Object caps), `winbelt box --snapshot` + `winbelt rollback --dry-run` |
| **3. Manage** | Zombie dev servers hog ports, `os error 32` hides locking PIDs, `.cmd`/`npx` MCP servers flash consoles & break JSON-RPC | `winbelt bg` (bidirectional **ConPTY**), `winbelt lock` (`RmGetList`), `winbelt ports`, `winbelt mcp-wrap`, `winbelt hook` |

> **Optional Desktop Extension (`winbelt ctl`)**: Native Win32/UIA3 clipboard, window control, background `PrintWindow` PNG capture, UIA3 accessibility tree inspection, and desktop notifications — built on the same zero-dependency core.

---

## Benchmarks

### v0.4.0 streaming benchmark

Local Windows release builds, one warmup and five timed runs per case. Throughput includes Python producer startup and byte counting via `wc -c`. Memory is the maximum peak working set of WinBelt alone, excluding Python. The producer pauses for 500 ms after the first line in the latency case.

| Metric | v0.3.2 | v0.4.0 |
|---|---:|---:|
| Median throughput, 64 MiB | 327.7 MiB/s | 716.7 MiB/s |
| Peak working set, 64 MiB | 266.25 MiB | 10.17 MiB |
| Median first-line latency | 570.8 ms | 60.1 ms |

Run `cargo build --release --bin winbelt` then `python scripts/bench-stream.py --baseline PATH_TO_OLD_EXE`. Omit `--baseline PATH_TO_OLD_EXE` to measure the current build alone.

### Historical v0.3.1 measurements

Measured on Windows 11 x64 using [scripts/bench.ps1](scripts/bench.ps1) (**15 runs + 2 warmups**, output equivalence & exit code verified before timing, `winbelt.exe` v0.3.1 = **2.71 MB**):

| Benchmark | **WinBelt** (Median / P95) | Git Bash (Median / P95) | PowerShell 5.1 (Median / P95) | PowerShell 7 (Median / P95) |
|---|---:|---:|---:|---:|
| 3-stage pipeline cold start (`echo \| grep \| tr`) | **9.7 ms / 10.5 ms** | 61.7 ms / 65.9 ms | 204.5 ms / 216.3 ms | 287.3 ms / 293.3 ms |
| Recursive code search (`grep -rn` across `crates/`) | **17.4 ms / 18.6 ms** | 43.3 ms / 51.9 ms | 249.4 ms / 254.1 ms | — |
| Kernel AppContainer (`--kernel --no-net --keep-acl`) | **63.2 ms / 66.8 ms** | — | — | — |
| **30-command AI Agent session** (`10× grep + 10× find + 10× head/wc`) | **0.38 s** | 2.17 s (**5.7× slower**) | 6.28 s (**16.5× slower**) | — |

---

## Installation

Choose the installation method that matches your security workflow:

### Option A: Cargo (build directly from crates.io source)

```powershell
cargo install winbelt
```

### Option B: Manual Release Download + SHA256 Verification (recommended for air-gapped / security-first setups)

1. Download `winbelt-v0.4.0-x86_64-pc-windows-msvc.zip` and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/LexianLix/WinBelt/releases/latest).
2. Verify the archive hash before extracting:

```powershell
Get-FileHash .\winbelt-v0.4.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256
# Compare against the exact ZIP entry in SHA256SUMS.txt from the same release.
Get-Content .\SHA256SUMS.txt
```

3. Extract `winbelt.exe` to any folder on your `PATH` (for example `%LOCALAPPDATA%\WinBelt\bin`).

### Option C: PowerShell Convenience Script

You can inspect [install.ps1](install.ps1) first — it downloads the official GitHub Release ZIP, verifies `SHA256SUMS.txt`, and adds `%LOCALAPPDATA%\WinBelt\bin` to your user `PATH`:

```powershell
irm https://raw.githubusercontent.com/LexianLix/WinBelt/main/install.ps1 | iex
```

### Bootstrap Your AI Clients (5 seconds)

```powershell
winbelt doctor --fix              # Audit & auto-fix safe Git/UTF-8 traps
winbelt setup --apply --dry-run   # Preview auto-configuring Claude Code, Cursor, Codex, Antigravity, Gemini CLI
winbelt setup --apply             # Backup (.winbelt.bak) and merge MCP config + install SKILL.md
winbelt hook install-claude       # Enable Claude Code PreToolUse guard & PostToolUse lock/port diagnosis
```

---

## Core Workflows

### 1. Run — Fast POSIX Execution & Forced UTF-8

```powershell
winbelt exec 'FOO=WinBelt echo "你好 $FOO" | grep -i winbelt && ls crates/*/Cargo.toml 2>/dev/null'
winbelt exec 'echo "{\"agent\":\"winbelt\",\"tools\":18}" | jq -r ".agent"'
```

Built-in pure-Rust commands: `grep`, `find`, `jq`, `diff`, `base64`, `xargs`, `rm -rf` (with automatic `RmGetList` lock diagnosis on `os error 32`), `head`, `tail`, `cat`, `wc`, `sed`, `sort`, `uniq`, `cut`, `tr`, `tee`, `stat`, `date`, `mktemp`, `which`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`. Every spawned command tree runs inside a Win32 Job Object (`KILL_ON_JOB_CLOSE`) with forced UTF-8 decoding (lossless GB18030/CP1252 fallback).

### Streaming and output limits

Plain `exec` forwards output as it arrives. Windows anonymous pipes run stages concurrently and block upstream writers when readers fall behind. Streaming paths include external programs, plain `cat`, single-input `head`, `wc -l`, `wc -c`, `seq`, stdin `grep` and ASCII `tr`. Up to 128 stages share a deadline and use separate working directories and environments.

```powershell
winbelt exec 'seq 1000000 | grep 123 | head -n 3'
winbelt exec --json --max-output-bytes 1024 'seq 10000'
```

`exec` and `box` share an 8 MiB default budget across stdout and stderr for the entire script. Zero discards output. MCP accepts `max_output_bytes`. After the limit, readers keep draining without changing the command exit code. JSON and MCP report `output_truncated: true`. Plain CLI warns on stderr. Intermediate pipes and file redirects bypass the capture budget. Use `winbelt exec 'seq 1000000 > result.txt'` to keep all bytes.

The output budget does not bound total process memory. Whole-input tools such as `sort`, `jq` and `xargs` reject stdin above 8 MiB. Streaming `grep` limits individual lines to 8 MiB. File-based and other buffered builtins can allocate additional working memory.

### 2. Isolate — Kernel AppContainer Sandbox & Safe Rollback Snapshots

```powershell
# True Windows Kernel AppContainer (no Admin required):
# Blocks reading ~/.ssh / ~/.aws and blocks all outbound sockets at the Windows kernel!
winbelt box --kernel --no-net --keep-acl --workspace . "python script.py"

# Capture a lightweight rollback snapshot before risky agent edits, preview, then undo cleanly
winbelt box --snapshot --workspace . "python refactor.py"
winbelt rollback --dry-run
winbelt rollback

# Revoke cached AppContainer workspace ACE anytime
winbelt box --revoke-acl --workspace .
```

**Rollback Safety Guarantees (`v0.3.1+`)**:
- `winbelt rollback` defaults strictly to the latest snapshot of the **current working directory** (use `--workspace PATH` or an explicit snapshot ID for another project).
- Preview exact restore/remove counts with `--dry-run` before mutating disk.
- Snapshots cover up to 5,000 files (≤ 5 MiB each, depth 8, excluding `.git`, `target`, `node_modules`, `.venv`).
- **Partial or pre-0.3.1 snapshots never auto-delete files** — they only restore verified backed-up files so original files beyond the cap can never be lost.

### 3. Manage — ConPTY Dev Servers, File Locks, Ports, MCP Proxy & Hooks

```powershell
# Bidirectional Win32 ConPTY background runner
winbelt bg start --name web --wait-port 3000 -- npm run dev
winbelt bg send web "r" --enter           # Send live input / Ctrl-C (\x03) over Windows Named Pipe
winbelt bg logs web --tail 80             # ANSI-stripped UTF-8 logs
winbelt bg stop web                       # Cleanly terminates entire child tree (0 leaked ports)

# File-lock doctor (Win32 Restart Manager) & millisecond port radar (IP Helper)
winbelt lock ./target --kill
winbelt ports 3000 --kill
```

**Windowless, Zombie-Free MCP Proxy (`winbelt mcp-wrap`)** — eliminates flashing `.cmd` / `npx` / `uvx` console windows, scrubs BOM/CRLF, diverts stray non-JSON stdout banners to stderr, and kills child trees on editor exit:

```json
{
  "mcpServers": {
    "filesystem": {
      "command": "winbelt",
      "args": ["mcp-wrap", "--", "npx", "-y", "@modelcontextprotocol/server-filesystem", "."]
    }
  }
}
```

**Claude Code Native Hooks (`winbelt hook`)**:
- `PreToolUse`: blocks catastrophic root wipes, `C:\Windows\System32` edits, and `~/.ssh` / `~/.aws` / `~/.gnupg` reads.
- `PostToolUse`: automatically catches `os error 32` / `EBUSY` / `EADDRINUSE` and injects live `RmGetList` lock-holder or port-owner diagnostics straight into the agent's context.

### Optional Extension: Desktop Semantic Control (`winbelt ctl`)

```powershell
winbelt ctl windows
winbelt ctl capture --window "Chrome" -o preview.png
winbelt ctl ui tree --window "Notepad" --depth 4 --json
winbelt ctl ui invoke --window "Calculator" --element "Seven"
winbelt ctl notify "WinBelt" "Build & tests passed!"
```

---

## Unified MCP Server (18 Native Tools)

```json
{
  "mcpServers": {
    "winbelt": {
      "command": "winbelt",
      "args": ["mcp"]
    }
  }
}
```

| Pillar | MCP Tools | Purpose |
|---|---|---|
| **Run** | `winbelt_exec` | Native POSIX shell + Rust Unix/macOS builtins + forced UTF-8 + Job Object |
| **Isolate** | `winbelt_sandbox_run` | Job Object + Restricted Token / Kernel AppContainer (`kernel_isolation: true`) + `snapshot` + diff audit |
| **Manage** | `winbelt_bg_start` / `logs` / `send` / `stop` | Full bidirectional Win32 ConPTY background service lifecycle |
| **Manage** | `winbelt_find_lock`, `winbelt_ports`, `winbelt_kill_tree`, `winbelt_doctor` | Win32 Restart Manager locks, native IP Helper ports, tree kill, environment diagnostics |
| **Desktop** | `winbelt_clipboard_get` / `set`, `winbelt_windows_list` / `action`, `winbelt_capture`, `winbelt_ui_tree` / `ui_action`, `winbelt_notify` | Native Win32 clipboard, window management, background `PrintWindow` capture, UIA3 tree/actions, toasts |

Every CLI subcommand also supports `--json` for structured consumption.

---

## Architecture & Roadmap

```text
winbelt.exe (~2.74 MiB — CLI + 18-Tool MCP Server + Claude Hook Engine)
├── winbelt-core     Win32 Job Objects, Restart Manager (RmGetList), IP Helper ports, UTF-8 & POSIX paths
├── winbelt-shell    Native POSIX parser (&&, ||, |, redirects, globs) + pure-Rust Unix/macOS builtins
├── winbelt-sandbox  Kernel AppContainer (cached ACL), safe snapshots/rollback, ConPTY + Named Pipe, hooks, mcp-wrap, doctor
├── winbelt-desktop  Optional Desktop Extension: Win32 clipboard, windows, PrintWindow capture, UIA3 tree, toasts
└── winbelt-cli      Unified CLI (--json everywhere), 18-tool MCP stdio server, multi-client setup
```

- **`v0.4.0`**: True OS-level streaming shell pipelines, backpressure, and configurable output size ceilings.
- **`v0.3.2`** — Shared deadline, byte-preserving external pipelines and redirects, JSON errors, mandatory installer checksums and session-owned TCP readiness.
- **`v0.3.1`**: Workspace-scoped rollback, partial-snapshot non-deletion safety invariant, `--dry-run`, 36/36 tests, 15-run P95 + 30-command agent workload benchmarks.
- **`v0.5.0`**: Deeper sandbox boundary verification matrix & explicit security model documentation.
- **`v1.0.0`**: Frozen CLI/MCP JSON schemas and stability guarantees.

## License

MIT © LexianLix & WinBelt Contributors
