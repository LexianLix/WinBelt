<div align="center">

# WinBelt

**The missing Seatbelt & native Rust runtime for AI agents on Windows.**

[![CI](https://img.shields.io/github/actions/workflow/status/winbelt/winbelt/ci.yml?branch=main&style=flat-square)](https://github.com/winbelt/winbelt/actions)
[![Version](https://img.shields.io/badge/version-0.2.0-0A84FF?style=flat-square)](CHANGELOG.md)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=flat-square)](https://github.com/winbelt/winbelt)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange?style=flat-square)](https://www.rust-lang.org/)

English | [简体中文](README.zh-CN.md)

</div>

---

## Why WinBelt?

AI coding agents (Claude Code, Codex, Cursor, Antigravity, Gemini CLI, Windsurf) feel effortless on macOS — and painful on Windows. **WinBelt** packs the missing Windows systems layer into a single **2.63 MB** zero-dependency Rust binary:

| Pain point on Windows | macOS native advantage | How **WinBelt** fixes it |
|---|---|---|
| `&&`, pipes, globs, `grep`, `jq`, `rm -rf`, `/dev/null` break in PowerShell 5.1; Git Bash is slow | Fast POSIX shell | **`winbelt exec`** — native Rust POSIX engine (`9.6 ms` cold start) + built-in `grep`, `find`, `jq`, `diff`, `base64`, `xargs`, `rm -rf`, `sed`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open` |
| GBK / CP936 / CP1252 garbled output & CRLF drift | UTF-8 everywhere | **Forced end-to-end UTF-8** + lossless GB18030/CP1252 decoding & `\r\n` normalization |
| Killing a command leaves zombie child servers hogging ports | Clean process groups | **Win32 Job Objects** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on every spawned command tree |
| `os error 32` / `Access Denied` deleting `target/` or `node_modules/` | Delete open files freely | **`winbelt lock`** — instant Win32 Restart Manager (`RmGetList`) lock diagnosis (also auto-runs on `rm` failures) |
| No lightweight `sandbox-exec` / Seatbelt equivalent | macOS Seatbelt | **`winbelt box --kernel`** — true **Windows Kernel AppContainer** (kernel-enforced workspace ACL + kernel socket blocking with `--no-net`) + Job Object caps + file diff audit |
| Dev servers buffer/hang without a TTY and leak ports on exit | Clean PTY sessions | **`winbelt bg`** — native Win32 **ConPTY (`CreatePseudoConsole`)** background runner with ANSI-stripped logs, `--wait-port` / `--wait-regex` readiness gates, and zero-zombie cleanup |
| `.cmd` / `npx` / `uvx` MCP servers flash black consoles, leak zombies, or crash on CRLF/stdout banners | Clean stdio MCP | **`winbelt mcp-wrap`** — `CREATE_NO_WINDOW`, BOM/CRLF scrub, non-JSON stdout diversion to stderr, Job Object cleanup |
| Automating desktop apps requires slow brittle PowerShell scripts | AppleScript / `pbcopy` / `open` | **`winbelt ctl`** — native Win32/UIA3 clipboard, window control, background `PrintWindow` PNG capture, UIA3 accessibility tree, native notifications |

---

## Real-World Benchmarks

Measured on Windows 11 x64 (`scripts/bench.ps1`, median of 5 runs, `winbelt.exe` release build = **2.63 MB**):

| Benchmark | **WinBelt** | Git Bash | PowerShell 5.1 | PowerShell 7 | Speedup |
|---|---:|---:|---:|---:|---|
| 3-stage pipeline cold start (`echo \| grep \| tr`) | **9.6 ms** | 60.7 ms | 203.0 ms | 286.4 ms | **6.3× vs Git Bash · 21× vs PS5 · 30× vs PS7** |
| Recursive code search (`grep -rn` across `crates/`) | **17.1 ms** | 42.4 ms | 249.3 ms | — | **2.5× vs Git Bash · 14.6× vs PS5** |
| Listening port + process radar (`winbelt ports`) | **14.1 ms** | — | — | — | Same speed as raw `netstat -ano` (`13.4 ms`), plus process name, exe path & JSON |

---

## Architecture

```text
winbelt.exe (2.63 MB — CLI + 17-Tool Unified MCP stdio Server)
├── winbelt-core     Win32 Job Objects, Restart Manager (RmGetList), IP Helper ports, UTF-8 & POSIX path translation
├── winbelt-shell    Native POSIX parser (&&, ||, |, redirects, globs) + pure-Rust Unix/macOS builtins (incl. jq, diff, xargs)
├── winbelt-sandbox  Kernel AppContainer Seatbelt, Restricted Token, ConPTY bg manager, mcp-wrap, doctor --fix
├── winbelt-desktop  "AppleScript for Windows": Win32 clipboard, windows, PrintWindow capture, UIA3 tree, toasts
└── winbelt-cli      Unified CLI (--json everywhere), 17-tool MCP stdio server, and multi-client `setup --apply`
```

---

## Quick Start

### Install from source

```powershell
git clone https://github.com/winbelt/winbelt.git
cd winbelt
cargo install --path crates/winbelt-cli
```

### 1. One-command setup & self-healing doctor

```powershell
# Audit Windows AI-readiness and auto-fix safe Git/UTF-8 traps
winbelt doctor --fix

# Preview auto-configuring Claude Code, Cursor, Codex, Antigravity, Gemini CLI, Windsurf + SKILL.md
winbelt setup --apply --dry-run

# Apply configuration (automatically creates .winbelt.bak backups)
winbelt setup --apply
```

### 2. Fast POSIX commands, globs & `jq` natively on Windows

```powershell
winbelt exec 'FOO=WinBelt echo "你好 $FOO" | grep -i winbelt && ls crates/*/Cargo.toml 2>/dev/null'
winbelt exec 'echo "{\"agent\":\"winbelt\",\"tools\":17}" | jq -r ".agent"'
```

### 3. True Windows Kernel Seatbelt Sandbox (`winbelt box`)

```powershell
# True Windows Kernel AppContainer: blocks reading ~/.ssh & blocks all sockets at the OS kernel!
winbelt box --kernel --no-net --workspace . "python script.py"

# Read-only workspace inspection + automatic file mutation audit
winbelt box --ro --workspace . "grep -rn TODO crates/"

# Memory/CPU/timeout caps + secret-scrubbing environment
winbelt box --workspace . --max-mem-mb 1024 --max-cpu 50 --timeout 30000 --clean-env "cargo test"
```

### 4. ConPTY Background Dev Server Manager (`winbelt bg`)

```powershell
# Start inside native Win32 ConPTY and wait until port 3000 is listening
winbelt bg start --name web --wait-port 3000 -- npm run dev

# Inspect ANSI-clean logs and active listening ports
winbelt bg list
winbelt bg logs web --tail 80

# Terminate the entire child process tree cleanly (0 zombies, 0 leaked ports)
winbelt bg stop web
```

### 5. Diagnose & release Windows file locks (`os error 32`) & ports

```powershell
winbelt lock ./target
winbelt lock ./target --kill

winbelt ports 3000
winbelt ports 3000 --kill
```

### 6. Wrap any noisy Windows `.cmd` / `npx` / `uvx` MCP server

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

### 7. Desktop semantic control ("AppleScript for Windows")

```powershell
winbelt ctl windows
winbelt ctl capture --window "Chrome" -o preview.png
winbelt ctl ui tree --window "Notepad" --depth 4 --json
winbelt ctl ui invoke --window "Calculator" --element "Seven"
winbelt ctl clipboard get
winbelt ctl notify "WinBelt" "Build & tests passed!"
```

---

## Unified MCP Server (17 Native Tools)

Register WinBelt once in **Claude Code, Codex, Cursor, Antigravity, Windsurf, or Gemini CLI**:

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
| `winbelt_sandbox_run` | Windows Seatbelt sandbox (supports `kernel_isolation: true` for AppContainer + diff audit) |
| `winbelt_bg_start` / `logs` / `stop` | Native ConPTY background dev server lifecycle with port/regex readiness & ANSI-clean logs |
| `winbelt_find_lock` | Win32 Restart Manager (`RmGetList`) file & directory lock investigator |
| `winbelt_ports` | Native IP Helper TCP/UDP port-to-PID table |
| `winbelt_kill_tree` | Terminate PID or port owner plus all descendant child processes |
| `winbelt_clipboard_get` / `set` | Native Win32 UTF-8 clipboard read/write |
| `winbelt_windows_list` / `action` | Enumerate and focus/minimize/maximize/move/close desktop windows |
| `winbelt_capture` | Background `PrintWindow` window screenshot or primary monitor PNG capture |
| `winbelt_ui_tree` / `ui_action` | Native UIA3 accessibility tree inspection + invoke/type/click |
| `winbelt_notify` | Native Windows desktop toast notifications |
| `winbelt_doctor` | Full Windows AI-agent environment diagnostic report |

Every CLI subcommand also supports `--json` for structured agent and script consumption.

---

## License

MIT © WinBelt Contributors
