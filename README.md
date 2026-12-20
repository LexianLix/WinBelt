<div align="center">

# WinBelt

**A native Windows runtime for coding agents.**

[![CI](https://img.shields.io/github/actions/workflow/status/LexianLix/WinBelt/ci.yml?branch=main&style=flat-square)](https://github.com/LexianLix/WinBelt/actions)
[![Release](https://img.shields.io/github/v/release/LexianLix/WinBelt?style=flat-square&color=137d73)](https://github.com/LexianLix/WinBelt/releases/tag/v0.4.0)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=flat-square)](https://github.com/LexianLix/WinBelt)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square)](LICENSE)

**[Download for Windows x64](https://github.com/LexianLix/WinBelt/releases/download/v0.4.0/winbelt-v0.4.0-x86_64-pc-windows-msvc.zip)**　·　[Quick start](#start)　·　[MCP](#mcp)　·　[Benchmarks](#bench)　·　[简体中文](README.zh-CN.md)

<img src="assets/winbelt-demo.gif" width="920" alt="WinBelt counts a million lines and prints the first three matches for 123." />

</div>

Run Unix-style pipelines, isolate commands and manage dev servers from PowerShell. One Rust executable includes a shell, Windows process tools and an MCP server for Claude Code, Codex, Cursor and other clients.

**64 MiB pipeline test**　Peak working set for WinBelt fell from 266.25 MiB to **10.17 MiB**. [See methodology](#bench)

<a id="start"></a>

## Try it in PowerShell

Download the [v0.4.0 ZIP and checksums](https://github.com/LexianLix/WinBelt/releases/tag/v0.4.0), extract the archive and open PowerShell next to `winbelt.exe`. These two commands use builtins only.

```powershell
.\winbelt.exe exec 'seq 1000000 | wc -l'
# 1000000

.\winbelt.exe exec 'seq 1000000 | grep 123 | head -n 3'
# 123
# 1123
# 1230
```

Add the folder to your user `PATH` to use `winbelt` from any project. The demo replays actual output with timing adjusted for readability.

<details>
<summary>Verify the ZIP · PowerShell installer · Cargo</summary>

1. Download `winbelt-v0.4.0-x86_64-pc-windows-msvc.zip` and `SHA256SUMS.txt` from [GitHub Releases](https://github.com/LexianLix/WinBelt/releases/tag/v0.4.0).
2. Verify the archive hash before extracting:

```powershell
Get-FileHash .\winbelt-v0.4.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256
# Compare against the exact ZIP entry in SHA256SUMS.txt from the same release.
Get-Content .\SHA256SUMS.txt
```

3. Extract `winbelt.exe` to any folder on your `PATH` (for example `%LOCALAPPDATA%\WinBelt\bin`).

You can inspect [install.ps1](install.ps1) first — it downloads the official GitHub Release ZIP, verifies `SHA256SUMS.txt`, and adds `%LOCALAPPDATA%\WinBelt\bin` to your user `PATH`:

```powershell
irm https://raw.githubusercontent.com/LexianLix/WinBelt/main/install.ps1 | iex
```

With Rust installed, build the pinned tag below. `cargo install winbelt` follows [crates.io](https://crates.io/crates/winbelt), which may lag GitHub Releases.

```powershell
cargo install --git https://github.com/LexianLix/WinBelt.git --tag v0.4.0 --locked winbelt
```

</details>

## Pick a task

| I want to… | Start here |
|---|---|
| Limit what the agent reads back | [`exec --max-output-bytes`](#pipes) |
| Preview client configuration changes | [`setup --apply --dry-run`](#mcp) |
| Preview rollback counts | [`rollback --dry-run`](#box) |
| Find a port owner or a file lock | [`ports` and `lock`](#manage) |
| Start a server and wait for a listener | [`bg start --wait-port`](#manage) |

<a id="pipes"></a>

## Stream data and bound the response

```powershell
winbelt exec --json --max-output-bytes 8 'seq 1000000 | wc -l'
```

All million lines reach `wc`. Only the final `1000000` and newline count toward the eight-byte limit.

Plain `exec` forwards output as it arrives. Windows anonymous pipes run stages concurrently and block upstream writers when readers fall behind. Streaming paths include external programs, plain `cat`, single-input `head`, `wc -l`, `wc -c`, `seq`, stdin `grep` and ASCII `tr`. Up to 128 stages share a deadline and use separate working directories and environments.

`exec` and `box` share an 8 MiB default budget across stdout and stderr for the entire script. Zero discards output. MCP accepts `max_output_bytes`. After the limit, readers keep draining without changing the command exit code. JSON and MCP report `output_truncated: true`. Plain CLI warns on stderr. Intermediate pipes and file redirects bypass the capture budget. Use `winbelt exec 'seq 1000000 > result.txt'` to keep all bytes.

The output budget does not bound total process memory. Whole-input tools such as `sort`, `jq` and `xargs` reject stdin above 8 MiB. Streaming `grep` limits individual lines to 8 MiB. File-based and other buffered builtins can allocate additional working memory.

<details>
<summary>Shell syntax and builtins</summary>

WinBelt supports `&&`, `||`, globs and redirects. Bash-specific scripts still require Bash.

Built-in pure-Rust commands: `grep`, `find`, `jq`, `diff`, `base64`, `xargs`, `rm -rf` (with automatic `RmGetList` lock diagnosis on `os error 32`), `head`, `tail`, `cat`, `wc`, `sed`, `sort`, `uniq`, `cut`, `tr`, `tee`, `stat`, `date`, `mktemp`, `which`, `lsof`, `kill`, `pbcopy`, `pbpaste`, `open`.

</details>

<a id="mcp"></a>

## Connect your coding agent

Preview changes for Claude Code, Cursor, Codex, Antigravity, Gemini CLI or Windsurf. The second command applies the Codex configuration.

```powershell
winbelt setup --apply --dry-run
winbelt setup --apply --target codex
```

For clients that accept `mcpServers` JSON, add this entry manually. Make sure your editor can find `winbelt` on `PATH`.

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

<details>
<summary>All 18 MCP tools</summary>

| Task | MCP tools |
|---|---|
| Commands | `winbelt_exec`, `winbelt_sandbox_run` |
| Services | `winbelt_bg_start`, `winbelt_bg_logs`, `winbelt_bg_send`, `winbelt_bg_stop` |
| Diagnostics | `winbelt_find_lock`, `winbelt_ports`, `winbelt_kill_tree`, `winbelt_doctor` |
| Desktop | `winbelt_clipboard_get`, `winbelt_clipboard_set`, `winbelt_windows_list`, `winbelt_window_action`, `winbelt_capture`, `winbelt_ui_tree`, `winbelt_ui_action`, `winbelt_notify` |

</details>

<details>
<summary>MCP proxy, Claude Code hooks and desktop commands</summary>

Wrap another stdio server to keep startup banners off its JSON channel.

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

`winbelt hook install-claude` installs pre-command checks and post-error diagnostics. `winbelt doctor` reports environment settings. `winbelt doctor --fix` changes Git configuration.

### Optional Extension: Desktop Semantic Control (`winbelt ctl`)

```powershell
winbelt ctl windows
winbelt ctl capture --window "Chrome" -o preview.png
winbelt ctl ui tree --window "Notepad" --depth 4 --json
winbelt ctl ui invoke --window "Calculator" --element "Seven"
winbelt ctl notify "WinBelt" "Build & tests passed!"
```

</details>

<a id="box"></a>

## Isolate a command or preview a rollback

The first command uses AppContainer. The second takes a source snapshot in the current directory before running your script.

```powershell
winbelt box --kernel --no-net --workspace . "echo ready"

winbelt box --snapshot --workspace . "python refactor.py"
winbelt rollback --dry-run
```

> **Check the counts before running `winbelt rollback`.** It selects the latest snapshot for the current directory. A complete snapshot can remove files created later, including your own work. Incomplete and legacy snapshots only restore backed-up files.

Snapshots cover up to 5,000 files, 5 MiB per file and eight levels of depth. They skip directories such as `.git`, `node_modules` and `target`. If you used `--keep-acl`, revoke the cached permission with `winbelt box --revoke-acl --workspace .`.

<a id="manage"></a>

## Manage a development server

For an npm project that listens on port 3000, wait for the child process tree to open that port. Replace the port and startup command to match your project.

```powershell
winbelt bg start --name web --wait-port 3000 -- npm run dev
winbelt bg logs web --tail 80
winbelt ports 3000
winbelt bg stop web
```

Send input with `winbelt bg send web "r" --enter` while the session is running. To inspect a file lock without terminating anything, run `winbelt lock ./target`.

<a id="bench"></a>

## What changed in v0.4.0?

Local Windows release builds, one warmup and five timed runs per case. Throughput includes Python producer startup and byte counting via `wc -c`. Memory is the maximum peak working set of WinBelt alone, excluding Python. The producer pauses for 500 ms after the first line in the latency case.

| Metric | v0.3.2 | v0.4.0 |
|---|---:|---:|
| Median throughput, 64 MiB | 327.7 MiB/s | 716.7 MiB/s |
| Peak working set, 64 MiB | 266.25 MiB | 10.17 MiB |
| Median first-line latency | 570.8 ms | 60.1 ms |

Run `cargo build --release --bin winbelt` then `python scripts/bench-stream.py --baseline PATH_TO_OLD_EXE`. Omit `--baseline PATH_TO_OLD_EXE` to measure the current build alone.

See [benchmark code](scripts/bench-stream.py) and [streaming regression tests](crates/winbelt-cli/tests/streaming.rs).

<details>
<summary>Earlier benchmarks · v0.3.1</summary>

Measured on Windows 11 x64 using [scripts/bench.ps1](scripts/bench.ps1) (**15 runs + 2 warmups**, output equivalence & exit code verified before timing, `winbelt.exe` v0.3.1 = **2.71 MB**):

| Benchmark | **WinBelt** (Median / P95) | Git Bash (Median / P95) | PowerShell 5.1 (Median / P95) | PowerShell 7 (Median / P95) |
|---|---:|---:|---:|---:|
| 3-stage pipeline cold start (`echo \| grep \| tr`) | **9.7 ms / 10.5 ms** | 61.7 ms / 65.9 ms | 204.5 ms / 216.3 ms | 287.3 ms / 293.3 ms |
| Recursive code search (`grep -rn` across `crates/`) | **17.4 ms / 18.6 ms** | 43.3 ms / 51.9 ms | 249.4 ms / 254.1 ms | — |
| Kernel AppContainer (`--kernel --no-net --keep-acl`) | **63.2 ms / 66.8 ms** | — | — | — |
| **30-command AI Agent session** (`10× grep + 10× find + 10× head/wc`) | **0.38 s** | 2.17 s (**5.7× slower**) | 6.28 s (**16.5× slower**) | — |

</details>

## Development

Build with Rust stable on Windows. Integration tests and benchmarks also require Python.

```powershell
cargo build --release --locked --bin winbelt
cargo test --workspace --locked
python scripts/bench-stream.py
```

<details>
<summary>Workspace and roadmap</summary>

```text
winbelt.exe (~2.74 MiB — CLI + 18-Tool MCP Server + Claude Hook Engine)
├── winbelt-core     Win32 Job Objects, Restart Manager (RmGetList), IP Helper ports, UTF-8 & POSIX paths
├── winbelt-shell    Native POSIX parser (&&, ||, |, redirects, globs) + pure-Rust Unix/macOS builtins
├── winbelt-sandbox  Kernel AppContainer (cached ACL), safe snapshots/rollback, ConPTY + Named Pipe, hooks, mcp-wrap, doctor
├── winbelt-desktop  Optional Desktop Extension: Win32 clipboard, windows, PrintWindow capture, UIA3 tree, toasts
└── winbelt-cli      Unified CLI (--json everywhere), 18-tool MCP stdio server, multi-client setup
```

- **`v0.5.0`**: Deeper sandbox boundary verification matrix & explicit security model documentation.
- **`v1.0.0`**: Frozen CLI/MCP JSON schemas and stability guarantees.

</details>

If a command behaves differently on Windows, [open an issue](https://github.com/LexianLix/WinBelt/issues/new) with your WinBelt version, shell, minimal command and expected output. Redact secrets and private paths.

---

[MIT](LICENSE) · [Changelog](CHANGELOG.md) · [Releases](https://github.com/LexianLix/WinBelt/releases) · © LexianLix & WinBelt Contributors
