<div align="center">

# WinBelt

**面向 AI Agent 的 Windows 原生执行运行时。**

[![CI](https://img.shields.io/github/actions/workflow/status/LexianLix/WinBelt/ci.yml?branch=main&style=flat-square)](https://github.com/LexianLix/WinBelt/actions)
[![Crates.io](https://img.shields.io/crates/v/winbelt?style=flat-square&color=0A84FF)](https://crates.io/crates/winbelt)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square)](LICENSE)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=flat-square)](https://github.com/LexianLix/WinBelt)
[![Rust](https://img.shields.io/badge/built%20with-Rust-orange?style=flat-square)](https://www.rust-lang.org/)

[English](README.md) | 简体中文

<br/>

<img src="assets/hero-compare.svg" alt="Vanilla Windows vs WinBelt 对比" width="900" />

</div>

---

## 为什么需要 WinBelt？

Claude Code、Codex、Cursor、Antigravity、Gemini CLI 在 macOS / Linux 上如鱼得水，到了 Windows 却高频翻车。**WinBelt** 用一个 **~2.74 MiB** 零依赖纯 Rust 单文件，为 Windows 上的 AI Agent 补齐 **三大核心能力**：

| 核心能力 | 解决的 Windows 痛点 | 核心命令 |
|---|---|---|
| **1. Run（极速执行）** | PowerShell 5.1 不认 `&&`/`/dev/null`，Git Bash 冷启动慢，中文 GBK 乱码与 CRLF 冲突 | `winbelt exec`（原生 POSIX 解析、非引号 glob、纯 Rust `grep`/`jq`/`diff`/`xargs`/`rm -rf`/`lsof`、全链路强制 UTF-8） |
| **2. Isolate（内核隔离与可回滚）** | Windows 缺少轻量级 OS 沙箱；AI 误改大批代码后缺少一键后悔药 | `winbelt box --kernel --no-net`（Windows 原生 **AppContainer** 内核级文件+网络隔离 + Job Object 资源上限）、`winbelt box --snapshot` + `winbelt rollback --dry-run` |
| **3. Manage（进程与服务托管）** | 后台服务退出残留僵尸端口，`os error 32` 查不到谁锁了文件，`.cmd`/`npx` MCP 狂闪黑框且断连 | `winbelt bg`（双向 **ConPTY** 伪终端）、`winbelt lock`（`RmGetList` 秒查锁）、`winbelt ports`、`winbelt mcp-wrap`、`winbelt hook` |

> **可选桌面扩展（`winbelt ctl`）**：纯 Win32/UIA3 剪贴板、窗口控制、后台 `PrintWindow` 无抢焦 PNG 截图、UIA3 无障碍语义树与原生系统通知。

---

## 实测性能（Benchmark）

### v0.4.0 流式管道实测

Windows 本机 Release 构建，每项预热 1 次、测量 5 次。吞吐量包含 Python 生产者启动和 `wc -c` 字节校验。峰值工作集取 WinBelt 主进程的最大值，不含 Python 子进程。首行测试中生产者输出第一行后暂停 500 ms。

| 指标 | v0.3.2 | v0.4.0 |
|---|---:|---:|
| 64 MiB 吞吐量中位数 | 327.7 MiB/s | 716.7 MiB/s |
| 64 MiB 主进程峰值工作集 | 266.25 MiB | 10.17 MiB |
| 首行延迟中位数 | 570.8 ms | 60.1 ms |

复测命令为 `cargo build --release --bin winbelt` 和 `python scripts/bench-stream.py --baseline PATH_TO_OLD_EXE`。省略 `--baseline PATH_TO_OLD_EXE` 可单独测当前版本。

### v0.3.1 历史数据

基于 Windows 11 x64 使用 [scripts/bench.ps1](scripts/bench.ps1) 实测（**每项 15 次采样 + 2 次预热**，计时前校验各工具输出等价与退出码为 0，`winbelt.exe` v0.3.1 体积 = **2.71 MB**）：

| 测试项目 | **WinBelt**（中位数 / P95） | Git Bash（中位数 / P95） | PowerShell 5.1（中位数 / P95） | PowerShell 7（中位数 / P95） |
|---|---:|---:|---:|---:|
| 三段管道冷启动（`echo \| grep \| tr`） | **9.7 ms / 10.5 ms** | 61.7 ms / 65.9 ms | 204.5 ms / 216.3 ms | 287.3 ms / 293.3 ms |
| 递归源码搜索（`grep -rn` 搜索 `crates/`） | **17.4 ms / 18.6 ms** | 43.3 ms / 51.9 ms | 249.4 ms / 254.1 ms | — |
| 内核 AppContainer 沙箱（`--kernel --no-net --keep-acl`） | **63.2 ms / 66.8 ms** | — | — | — |
| **连续 30 步真实 AI Agent 会话**（`10× grep + 10× find + 10× head/wc`） | **0.38 s** | 2.17 s（**慢 5.7×**） | 6.28 s（**慢 16.5×**） | — |

---

## 安装方式

按你的安全习惯任选其一：

### 方式一：Cargo 源码安装（crates.io）

```powershell
cargo install winbelt
```

### 方式二：手动下载 Release 并校验 SHA256（适合安全敏感 / 离线环境）

1. 从 [GitHub Releases](https://github.com/LexianLix/WinBelt/releases/latest) 下载 `winbelt-v0.4.0-x86_64-pc-windows-msvc.zip` 与 `SHA256SUMS.txt`。
2. 解压前先核对哈希值：

```powershell
Get-FileHash .\winbelt-v0.4.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256
# 对照同一版本 SHA256SUMS.txt 中对应 ZIP 的哈希值。
Get-Content .\SHA256SUMS.txt
```

3. 将 `winbelt.exe` 解压到任意已加入 `PATH` 的目录（如 `%LOCALAPPDATA%\WinBelt\bin`）。

### 方式三：PowerShell 一键安装脚本

执行前可先审阅脚本源码 [install.ps1](install.ps1)（自动拉取官方 Release ZIP、校验 `SHA256SUMS.txt` 并写入用户 `PATH`）：

```powershell
irm https://raw.githubusercontent.com/LexianLix/WinBelt/main/install.ps1 | iex
```

### 5 秒完成本机 AI 客户端接入

```powershell
winbelt doctor --fix              # 体检并自动修复安全项（Git longpaths / autocrlf / quotepath）
winbelt setup --apply --dry-run   # 预览即将修改的客户端配置（不落盘）
winbelt setup --apply             # 自动备份（.winbelt.bak）并接入 Claude Code / Cursor / Codex / Antigravity / Gemini CLI + SKILL.md
winbelt hook install-claude       # 启用 Claude Code PreToolUse 安全护栏 & PostToolUse 自动查锁/查端口
```

---

## 核心用法

### 1. Run — 极速 POSIX 执行与强制 UTF-8

```powershell
winbelt exec 'FOO=WinBelt echo "你好 $FOO" | grep -i winbelt && ls crates/*/Cargo.toml 2>/dev/null'
winbelt exec 'echo "{\"agent\":\"winbelt\",\"tools\":18}" | jq -r ".agent"'
```

内置纯 Rust 命令：`grep`、`find`、`jq`、`diff`、`base64`、`xargs`、`rm -rf`（遇 `os error 32` 自动触发 `RmGetList` 诊断）、`head`、`tail`、`cat`、`wc`、`sed`、`sort`、`uniq`、`cut`、`tr`、`tee`、`stat`、`date`、`mktemp`、`which`、`lsof`、`kill`、`pbcopy`、`pbpaste`、`open`。所有外部命令均运行在 Win32 Job Object（`KILL_ON_JOB_CLOSE`）下并强制 UTF-8 解码（无损回退 GB18030 / CP1252）。

### 流式管道与输出上限

普通 `exec` 实时转发输出。外部程序和常用内置命令通过 Windows 匿名管道并发执行。下游读取慢时，系统会阻塞上游写入。支持流式处理的命令包括普通 `cat`、单输入 `head`、`wc -l`、`wc -c`、`seq`、标准输入模式的 `grep` 和 ASCII `tr`。管道最多 128 个阶段，各自使用独立的工作目录和环境，共享超时预算。

```powershell
winbelt exec 'seq 1000000 | grep 123 | head -n 3'
winbelt exec --json --max-output-bytes 1024 'seq 10000'
```

`exec` 和 `box` 默认给整个脚本的 stdout 和 stderr 合计分配 8 MiB，设为 0 可丢弃输出。MCP 使用 `max_output_bytes`。超限后继续排空管道，保留命令退出码，JSON 和 MCP 返回 `output_truncated: true`，普通 CLI 在 stderr 提示。中间管道和文件重定向不计入额度。需要完整结果时可用 `winbelt exec 'seq 1000000 > result.txt'`。

这个上限只控制输出，不限制整个进程的内存。需要完整标准输入的命令（如 `sort`、`jq` 和 `xargs`）最多读取 8 MiB，超限时返回错误。流式 `grep` 的单行上限为 8 MiB。文件型和其他非流式内置命令可能额外分配工作内存。

### 2. Isolate — 内核级 AppContainer 沙箱与安全快照回滚

```powershell
# 真·Windows 内核 AppContainer（无需管理员权限）：
# 内核级禁止读取 ~/.ssh / ~/.aws，加 --no-net 后内核直接拒绝所有 socket 外连！
winbelt box --kernel --no-net --keep-acl --workspace . "python script.py"

# 高风险改动前拍快照，先 --dry-run 预览，再一键回滚
winbelt box --snapshot --workspace . "python refactor.py"
winbelt rollback --dry-run
winbelt rollback

# 随时撤销已缓存的工作区 AppContainer 临时 ACL
winbelt box --revoke-acl --workspace .
```

**回滚安全保障（`v0.3.1+`）**：
- `winbelt rollback` 默认**严格限定当前工作目录**的最新快照（绝不跨项目误回滚；跨项目需显式传入 `--workspace 路径` 或具体快照 ID）。
- 支持 `winbelt rollback --dry-run` 在修改磁盘前预览待恢复和待清理的文件清单。
- 快照最多备份 5,000 个文件（单文件 ≤ 5 MiB、深度 8，自动跳过 `.git`、`target`、`node_modules`、`.venv`）。
- **不完整快照及旧版（v0.3.0）快照严禁自动删除文件**，只恢复校验完整的备份文件，彻底杜绝超量原文件被误删。

### 3. Manage — 双向 ConPTY 后台托管、查锁、端口雷达、MCP 护盾与 Hooks

```powershell
# 原生 Win32 ConPTY 后台开发服务器管理
winbelt bg start --name web --wait-port 3000 -- npm run dev
winbelt bg send web "r" --enter           # 通过 Windows Named Pipe 发送实时输入或 Ctrl-C (\x03)
winbelt bg logs web --tail 80             # 自动清洗 ANSI 转义码的干净日志
winbelt bg stop web                       # 整棵进程树零僵尸回收，立即释放端口

# Win32 Restart Manager 文件锁诊断 & IP Helper 毫秒端口雷达
winbelt lock ./target --kill
winbelt ports 3000 --kill
```

**无黑框、零僵尸 MCP 代理（`winbelt mcp-wrap`）**——解决 Windows 下 `.cmd` / `npx` / `uvx` MCP Server 狂闪黑框、CRLF/BOM 导致 JSON-RPC 崩溃、非 JSON 启动日志污染 stdout、关闭编辑器残留僵尸进程等顽疾：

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

**Claude Code 原生 Hook 引擎（`winbelt hook`）**：
- `PreToolUse`：自动拦截根路径递归删、`C:\Windows\System32` 修改以及读取 `~/.ssh` / `~/.aws` / `~/.gnupg` 敏感凭据。
- `PostToolUse`：检测到 `os error 32` / `EBUSY` / `EADDRINUSE` 时自动运行 `RmGetList` / `IP Helper`，将占用进程 PID 与一键释放命令直接注入 AI 上下文。

### 可选扩展：桌面语义控制（`winbelt ctl`）

```powershell
winbelt ctl windows
winbelt ctl capture --window "Chrome" -o preview.png
winbelt ctl ui tree --window "Notepad" --depth 4 --json
winbelt ctl ui invoke --window "Calculator" --element "Seven"
winbelt ctl notify "WinBelt" "Build & tests passed!"
```

---

## 统一 MCP Server（18 个原生 Windows 工具）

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

| 分类 | MCP 工具 | 用途 |
|---|---|---|
| **Run** | `winbelt_exec` | 原生 POSIX Shell + 纯 Rust Unix/macOS 内建命令 + 强制 UTF-8 + Job Object |
| **Isolate** | `winbelt_sandbox_run` | Job Object + Restricted Token / 内核 AppContainer（`kernel_isolation: true`）+ 快照 + 文件变更审计 |
| **Manage** | `winbelt_bg_start` / `logs` / `send` / `stop` | 完整双向 Win32 ConPTY 后台服务生命周期管理 |
| **Manage** | `winbelt_find_lock`、`winbelt_ports`、`winbelt_kill_tree`、`winbelt_doctor` | Restart Manager 查锁、IP Helper 端口雷达、进程树强杀、环境自检 |
| **Desktop** | `winbelt_clipboard_get` / `set`、`winbelt_windows_list` / `action`、`winbelt_capture`、`winbelt_ui_tree` / `ui_action`、`winbelt_notify` | 原生剪贴板、窗口控制、后台 `PrintWindow` 截图、UIA3 无障碍树/交互、桌面通知 |

所有 CLI 子命令同样支持全局 `--json` 结构化输出。

---

## 项目架构与路线图

```text
winbelt.exe (~2.74 MiB — CLI + 18 工具统一 MCP Server + Claude Hook 引擎)
├── winbelt-core     Win32 Job Objects、Restart Manager (RmGetList)、IP Helper 端口、UTF-8 与 POSIX 路径
├── winbelt-shell    原生 POSIX 解析器（&& / || / 管道 / 重定向 / glob）+ 纯 Rust Unix/macOS 内建命令
├── winbelt-sandbox  内核 AppContainer（ACL 缓存）、安全快照/回滚、双向 ConPTY + Named Pipe、Hooks、mcp-wrap、doctor
├── winbelt-desktop  可选桌面扩展：Win32 剪贴板、窗口管理、PrintWindow 截图、UIA3 语义树与系统通知
└── winbelt-cli      统一 CLI（全局 --json）、18 工具 MCP stdio Server、多客户端自动接入
```

- **`v0.4.0`**：Shell 引擎升级为真正 OS 级流式管道、背压控制与可配置输出上限。
- **`v0.3.2`** — 共享命令超时预算，修复外部程序间管道及重定向的字节损坏，统一 CLI 错误 JSON，强制安装校验，并按进程树判断 TCP 就绪状态。
- **`v0.3.1`**：工作区作用域回滚、不完整快照禁止自动删文件、回滚 `--dry-run`、36/36 测试全绿、15 次采样 P95 与 30 步 Agent 工作流实测。
- **`v0.5.0`**：完善沙箱权限矩阵与隔离边界安全文档。
- **`v1.0.0`**：稳定 CLI / MCP JSON 契约与长期兼容性承诺。

## 开源协议

MIT © LexianLix & WinBelt Contributors
