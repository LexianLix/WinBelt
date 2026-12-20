<div align="center">

# WinBelt

**The missing Seatbelt & native Rust runtime for AI agents on Windows.**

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

## Install in One Line

### PowerShell (recommended)

```powershell
irm https://raw.githubusercontent.com/LexianLix/WinBelt/main/install.ps1 | iex
```

### Cargo (crates.io)

```powershell
cargo install winbelt
```

Then bootstrap your Windows AI environment in 5 seconds:

```powershell
winbelt doctor --fix              # Audit & auto-fix Windows Git/UTF-8 traps
winbelt setup --apply             # Auto-configure Claude Code, Cursor, Codex, Antigravity, Gemini CLI + SKILL.md
winbelt hook install-claude       # Enable PreToolUse safety guard & PostToolUse auto lock/port diagnosis
```

---

## Real-World Benchmarks

Measured on Windows 11 x64 (`scripts/bench.ps1`, median of 5 runs, `winbelt.exe` release build ≈ **2.7 MB**):

| Benchmark | **WinBelt** | Git Bash | PowerShell 5.1 | PowerShell 7 | Speedup |
|---|---:|---:|---:|---:|---|
| 3-stage pipeline cold start (`echo \| grep \| tr`) | **9.6 ms** | 60.7 ms | 203.0 ms | 286.4 ms | **6.3× vs Git Bash · 21× vs PS5 · 30× vs PS7** |
| Recursive code search (`grep -rn` across `crates/`) | **17.1 ms** | 42.4 ms | 249.3 ms | — | **2.5× vs Git Bash · 14.6× vs PS5** |
| Listening port + process radar (`winbelt ports`) | **14.1 ms** | — | — | — | Same speed as raw `netstat -ano` (`13.4 ms`), plus process name, exe path & JSON |
| Kernel AppContainer Seatbelt (`--kernel --keep-acl`) | **66.6 ms** | — | — | — | Full Windows kernel filesystem + socket boundary (27× faster than uncached ACL) |

---

## What WinBelt Solves

| Pain point on Windows | macOS native advantage | How **WinBelt** fixes it |
|---|---|---|
| `&&`, pipes, globs, `grep`, `jq`, `rm -rf`, `/dev/null` break in PowerShell 5.1; Git Bash is slow | Fast POSIX shell | **`winbelt exec`** — native Rust POSIX engine (`9.6 ms`) + pure-Rust `grep`, `find`, `jq`, `diff`, `base64`, `xargs`, `rm -rf`, `sed`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open` |
| GBK / CP936 / CP1252 garbled output & CRLF drift | UTF-8 everywhere | **Forced end-to-end UTF-8** + lossless GB18030/CP1252 decoding & `\r\n` normalization |
| Killing a command leaves zombie child servers hogging ports | Clean process groups | **Win32 Job Objects** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on every spawned command tree |
| `os error 32` / `Access Denied` deleting `target/` or `node_modules/` | Delete open files freely | **`winbelt lock`** — instant Win32 Restart Manager (`RmGetList`) lock diagnosis (also auto-runs on `rm` & Claude `PostToolUse` hooks) |
| No lightweight `sandbox-exec` / Seatbelt equivalent | macOS Seatbelt | **`winbelt box --kernel`** — true **Windows Kernel AppContainer** (kernel workspace ACL + `--keep-acl` fast cache + kernel socket blocking via `--no-net` + `--snapshot` / `winbelt rollback` undo!) |
| Dev servers buffer/hang without a TTY and can't receive interactive input | Clean PTY sessions | **`winbelt bg`** — bidirectional Win32 **ConPTY (`CreatePseudoConsole`)** with ANSI-clean logs, `--wait-port`/`--wait-regex`, `bg send` via Windows Named Pipe, and zero-zombie cleanup |
| `.cmd` / `npx` / `uvx` MCP servers flash black consoles, leak zombies, or crash on CRLF/stdout banners | Clean stdio MCP | **`winbelt mcp-wrap`** — `CREATE_NO_WINDOW`, BOM/CRLF scrub, non-JSON stdout diversion to stderr, Job Object cleanup |
| Claude Code / Cursor run risky commands or hit cryptic Windows errors | Hooks + Unix tools | **`winbelt hook`** — native `PreToolUse` guard (blocks `~/.ssh`, system wipes) + `PostToolUse` auto-diagnosis (`os error 32` & `EADDRINUSE`) |
| Automating desktop apps requires slow brittle PowerShell scripts | AppleScript / `pbcopy` / `open` | **`winbelt ctl`** — native Win32/UIA3 clipboard, window control, background `PrintWindow` PNG capture, UIA3 accessibility tree, native toast notifications |

---

## Usage Examples

### 1. Fast POSIX commands, globs & `jq`
```powershell
winbelt exec 'FOO=WinBelt echo "你好 $FOO" | grep -i winbelt && ls crates/*/Cargo.toml 2>/dev/null'
winbelt exec 'echo "{\"agent\":\"winbelt\",\"tools\":18}" | jq -r ".agent"'
```

### 2. True Windows Kernel Seatbelt Sandbox + Rollback Undo
```powershell
# Windows Kernel AppContainer: blocks reading ~/.ssh & blocks all sockets at the OS kernel!
winbelt box --kernel --no-net --keep-acl --workspace . "python script.py"

# Capture a lightweight rollback snapshot before risky agent edits, then undo in one command
winbelt box --snapshot --workspace . "python refactor.py"
winbelt rollback --dry-run
winbelt rollback

# Revoke cached workspace AppContainer ACE anytime
winbelt box --revoke-acl --workspace .
```

Rollback defaults to the latest snapshot of the current directory. Use `--workspace PATH` or a snapshot ID to select another target. Preview counts with `--dry-run` before applying. A complete snapshot can remove new files, including your own edits since capture.

Snapshots cover up to 5,000 files of at most 5 MiB each, to depth 8, excluding directories such as `.git`, `target` and `node_modules`. Partial and pre-0.3.1 snapshots restore backed-up files only and never delete new files.

### 3. Bidirectional ConPTY Background Dev Server Manager
```powershell
# Start inside native Win32 ConPTY and wait until port 3000 is listening
winbelt bg start --name web --wait-port 3000 -- npm run dev

# Send interactive input / reload keys directly over Named Pipe
winbelt bg send web "r" --enter

# Inspect ANSI-clean logs and stop the entire child tree cleanly (0 zombies)
winbelt bg logs web --tail 80
winbelt bg stop web
```

### 4. File-Lock & Port Radar
```powershell
winbelt lock ./target --kill
winbelt ports 3000 --kill
```

### 5. Claude Code Native Hooks (`PreToolUse` + `PostToolUse`)
```powershell
winbelt hook install-claude --dry-run
winbelt hook install-claude
```

### 6. Windowless MCP Proxy (`winbelt mcp-wrap`)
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

### 7. Desktop Semantic Control ("AppleScript for Windows")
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

| MCP Tool | Purpose |
|---|---|
| `winbelt_exec` | Native POSIX shell + Rust Unix/macOS builtins (`grep`, `jq`, `diff`, `xargs`, globs) + UTF-8 + Job Object |
| `winbelt_sandbox_run` | Windows Seatbelt sandbox (`kernel_isolation: true` AppContainer + `keep_acl` + `snapshot` + diff audit) |
| `winbelt_bg_start` / `logs` / `send` / `stop` | Full bidirectional Win32 ConPTY background session manager |
| `winbelt_find_lock` | Win32 Restart Manager (`RmGetList`) file & directory lock investigator |
| `winbelt_ports` | Native IP Helper TCP/UDP port-to-PID table |
| `winbelt_kill_tree` | Terminate PID or port owner plus all descendant child processes |
| `winbelt_clipboard_get` / `set` | Native Win32 UTF-8 clipboard read/write |
| `winbelt_windows_list` / `action` | Enumerate and focus/minimize/maximize/move/close desktop windows |
| `winbelt_capture` | Background `PrintWindow` window screenshot or primary monitor PNG capture |
| `winbelt_ui_tree` / `ui_action` | Native UIA3 accessibility tree inspection + invoke/type/click |
| `winbelt_notify` | Native Windows desktop toast notifications |
| `winbelt_doctor` | Full Windows AI-agent environment diagnostic report |

---

## Architecture

```text
winbelt.exe (~2.7 MB — CLI + 18-Tool Unified MCP Server + Claude Hook Engine)
├── winbelt-core     Win32 Job Objects, Restart Manager (RmGetList), IP Helper ports, UTF-8 & POSIX paths
├── winbelt-shell    Native POSIX parser (&&, ||, |, redirects, globs) + pure-Rust Unix/macOS builtins (jq, diff, xargs)
├── winbelt-sandbox  Kernel AppContainer Seatbelt (cached ACL), snapshots/rollback, ConPTY + Named Pipe, hooks, mcp-wrap, doctor --fix
├── winbelt-desktop  "AppleScript for Windows": Win32 clipboard, windows, PrintWindow capture, UIA3 tree, toasts
└── winbelt-cli      Unified CLI (--json everywhere), 18-tool MCP stdio server, and multi-client `setup --apply`
```

## License

MIT © LexianLix & WinBelt Contributors
