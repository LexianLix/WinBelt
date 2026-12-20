<div align="center">

# WinBelt

**The missing Seatbelt & native Rust runtime for AI agents on Windows.**

[![CI](https://img.shields.io/github/actions/workflow/status/winbelt/winbelt/ci.yml?branch=main&style=flat-square)](https://github.com/winbelt/winbelt/actions)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=flat-square)](https://github.com/winbelt/winbelt)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange?style=flat-square)](https://www.rust-lang.org/)

English | [简体中文](README.zh-CN.md)

</div>

---

## Why WinBelt?

AI coding agents (Claude Code, Codex, Cursor, Antigravity, Gemini CLI, Windsurf) feel effortless on macOS — and painful on Windows:

| Pain point on Windows | macOS native advantage | How **WinBelt** fixes it in one ~2.5 MB Rust binary |
|---|---|---|
| `&&`, pipes, `grep`, `rm -rf`, `/dev/null` break in PowerShell 5.1; Git Bash cold-starts in ~200 ms | Fast POSIX shell | **`winbelt exec`** — native Rust POSIX engine + pure-Rust Unix/macOS builtins (`grep`, `find`, `rm -rf`, `head`, `tail`, `sed`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`) in milliseconds |
| GBK / CP936 / CP1252 garbled output & CRLF drift | UTF-8 everywhere | **Forced end-to-end UTF-8** + lossless GB18030/CP1252 decoding & `\r\n` normalization |
| Killing a command leaves zombie child servers hogging ports | Clean process groups | **Win32 Job Objects** (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) on every spawned command tree |
| `os error 32` / `Access Denied` deleting `target/` or `node_modules/` | Delete open files freely | **`winbelt lock`** — instant Win32 Restart Manager (`RmGetList`) lock diagnosis (also auto-runs on `rm` failures) |
| No lightweight `sandbox-exec` / Seatbelt equivalent | macOS Seatbelt | **`winbelt box`** — Win32 Restricted Token + Job Object memory/CPU/process caps + workspace boundary + file diff audit |
| `.cmd` / `npx` / `uvx` MCP servers flash black consoles, leak zombies, or crash on CRLF/stdout banners | Clean stdio MCP | **`winbelt mcp-wrap`** — `CREATE_NO_WINDOW`, BOM/CRLF scrub, non-JSON stdout diversion to stderr, Job Object cleanup |
| Automating desktop apps requires slow brittle PowerShell scripts | AppleScript / `pbcopy` / `open` | **`winbelt ctl`** — native Win32/UIA3 clipboard, window control, background `PrintWindow` PNG capture, UIA3 accessibility tree, native notifications |

---

## Architecture

WinBelt is a single zero-dependency Rust executable backed by a 5-crate workspace:

```text
winbelt.exe (CLI + Unified JSON-RPC 2.0 MCP stdio Server)
├── winbelt-core     Win32 Job Objects, Restart Manager (RmGetList), IP Helper ports, UTF-8 & POSIX path translation
├── winbelt-shell    Native POSIX parser (&&, ||, |, redirects) + pure-Rust Unix/macOS builtins
├── winbelt-sandbox  Windows Seatbelt (CreateRestrictedToken + workspace guard + diff audit), mcp-wrap, doctor
├── winbelt-desktop  "AppleScript for Windows": Win32 clipboard, windows, PrintWindow capture, UIA3 tree, toasts
└── winbelt-cli      Unified CLI (--json everywhere), 14-tool MCP stdio server, and `setup` installer
```

---

## Quick Start

### Install from source

```powershell
git clone https://github.com/winbelt/winbelt.git
cd winbelt
cargo install --path crates/winbelt-cli
```

### 1. Run POSIX commands natively with UTF-8 & zero zombies

```powershell
winbelt exec 'FOO=WinBelt echo "你好 $FOO" | grep -i winbelt && ls -la 2>/dev/null'
```

### 2. Diagnose & release Windows file locks (`os error 32`)

```powershell
winbelt lock ./target
winbelt lock ./target --kill
```

### 3. Instant port radar (`lsof -i` for Windows)

```powershell
winbelt ports 3000
winbelt ports 3000 --kill
```

### 4. Windows Seatbelt sandbox (`winbelt box`)

```powershell
# Run with 1 GB RAM cap, 30s timeout, scrubbed env, and automatic file-change audit
winbelt box --workspace . --max-mem-mb 1024 --timeout 30000 --clean-env "cargo test"

# Read-only exploration mode
winbelt box --ro --workspace . "grep -rn TODO src/"

# Direct executable under Win32 Restricted Token (DISABLE_MAX_PRIVILEGE | LUA_TOKEN)
winbelt box --direct --workspace . -- python script.py
```

### 5. Wrap any Windows `.cmd` / `npx` / `uvx` MCP server cleanly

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

No flashing black terminal windows, no CRLF/BOM parse crashes, no stray stdout banners breaking JSON-RPC, and zero orphan Node/Python child processes when your editor closes.

### 6. Desktop semantic control ("AppleScript for Windows")

```powershell
winbelt ctl windows
winbelt ctl capture --window "Chrome" -o preview.png
winbelt ctl ui tree --window "Notepad" --depth 4 --json
winbelt ctl ui invoke --window "Calculator" --element "Seven"
winbelt ctl clipboard get
winbelt ctl notify "WinBelt" "Build & tests passed!"
```

### 7. Audit Windows AI-agent readiness

```powershell
winbelt doctor
```

---

## Unified MCP Server (14 Native Tools)

Register WinBelt once in **Claude Code, Codex, Cursor, Antigravity, Windsurf, or Gemini CLI**:

```powershell
winbelt setup --install-skill
```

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
| `winbelt_exec` | Native POSIX shell + Rust Unix/macOS builtins + forced UTF-8 + Job Object cleanup |
| `winbelt_sandbox_run` | Windows Seatbelt sandbox with resource caps, workspace guard, and file diff audit |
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
