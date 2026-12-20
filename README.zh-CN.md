<div align="center">

# WinBelt

**面向编程助手的 Windows 原生运行时。**

[![CI](https://img.shields.io/github/actions/workflow/status/LexianLix/WinBelt/ci.yml?branch=main&style=flat-square)](https://github.com/LexianLix/WinBelt/actions)
[![Release](https://img.shields.io/github/v/release/LexianLix/WinBelt?style=flat-square&color=137d73)](https://github.com/LexianLix/WinBelt/releases/tag/v0.4.0)
[![Platform: Windows](https://img.shields.io/badge/platform-Windows%2010%2F11-0078D6?style=flat-square)](https://github.com/LexianLix/WinBelt)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg?style=flat-square)](LICENSE)

**[下载 Windows x64 版](https://github.com/LexianLix/WinBelt/releases/download/v0.4.0/winbelt-v0.4.0-x86_64-pc-windows-msvc.zip)**　·　[快速上手](#start)　·　[MCP](#mcp)　·　[性能实测](#bench)　·　[English](README.md)

<img src="assets/winbelt-demo.gif" width="920" alt="WinBelt 统计一百万行数据，再筛出前三个含 123 的数字。" />

</div>

在 PowerShell 里运行 Unix 风格管道、隔离命令、管理开发服务。一个 Rust 可执行文件集成了 Shell、Windows 进程工具和 MCP 服务，可接入 Claude Code、Codex、Cursor 等客户端。

**64 MiB 管道实测**　主进程峰值工作集从 266.25 MiB 降至 **10.17 MiB**。[查看测试条件](#bench)

<a id="start"></a>

## 在 PowerShell 里试一试

下载 [v0.4.0 压缩包和校验文件](https://github.com/LexianLix/WinBelt/releases/tag/v0.4.0)，解压后在 `winbelt.exe` 所在目录打开 PowerShell。下面两条命令只用内置工具，无需 Git Bash 或 WSL。

```powershell
.\winbelt.exe exec 'seq 1000000 | wc -l'
# 1000000

.\winbelt.exe exec 'seq 1000000 | grep 123 | head -n 3'
# 123
# 1123
# 1230
```

将该目录加入用户 `PATH`，即可在任意项目中使用 `winbelt`。动图按实际输出重绘，播放速度仅为方便阅读。

<details>
<summary>校验压缩包 · PowerShell 安装脚本 · Cargo</summary>

1. 从 [GitHub Releases](https://github.com/LexianLix/WinBelt/releases/tag/v0.4.0) 下载 `winbelt-v0.4.0-x86_64-pc-windows-msvc.zip` 与 `SHA256SUMS.txt`。
2. 解压前先核对哈希值：

```powershell
Get-FileHash .\winbelt-v0.4.0-x86_64-pc-windows-msvc.zip -Algorithm SHA256
# 对照同一版本 SHA256SUMS.txt 中对应 ZIP 的哈希值。
Get-Content .\SHA256SUMS.txt
```

3. 将 `winbelt.exe` 解压到任意已加入 `PATH` 的目录（如 `%LOCALAPPDATA%\WinBelt\bin`）。

执行前可先审阅脚本源码 [install.ps1](install.ps1)（自动拉取官方 Release ZIP、校验 `SHA256SUMS.txt` 并写入用户 `PATH`）：

```powershell
irm https://raw.githubusercontent.com/LexianLix/WinBelt/main/install.ps1 | iex
```

已安装 Rust 时，可直接从指定标签构建。`cargo install winbelt` 使用 [crates.io](https://crates.io/crates/winbelt) 上的版本，可能落后于 GitHub Release。

```powershell
cargo install --git https://github.com/LexianLix/WinBelt.git --tag v0.4.0 --locked winbelt
```

</details>

## 按任务查命令

| 想做什么 | 从这里开始 |
|---|---|
| 限制返回给 Agent 的输出量 | [`exec --max-output-bytes`](#pipes) |
| 预览客户端配置变更 | [`setup --apply --dry-run`](#mcp) |
| 查看回滚将恢复和删除多少个文件 | [`rollback --dry-run`](#box) |
| 查端口占用或文件锁 | [`ports` 和 `lock`](#manage) |
| 等开发服务开始监听端口 | [`bg start --wait-port`](#manage) |

<a id="pipes"></a>

## 流式管道与输出上限

```powershell
winbelt exec --json --max-output-bytes 8 'seq 1000000 | wc -l'
```

一百万行数据都会送到 `wc`。最后返回的 `1000000` 和换行符刚好占 8 字节。

普通 `exec` 实时转发输出。外部程序和常用内置命令通过 Windows 匿名管道并发执行。下游读取慢时，系统会阻塞上游写入。支持流式处理的命令包括普通 `cat`、单输入 `head`、`wc -l`、`wc -c`、`seq`、标准输入模式的 `grep` 和 ASCII `tr`。管道最多 128 个阶段，各自使用独立的工作目录和环境，共享超时预算。

`exec` 和 `box` 默认给整个脚本的 stdout 和 stderr 合计分配 8 MiB，设为 0 可丢弃输出。MCP 使用 `max_output_bytes`。超限后继续排空管道，保留命令退出码，JSON 和 MCP 返回 `output_truncated: true`，普通 CLI 在 stderr 提示。中间管道和文件重定向不计入额度。需要完整结果时可用 `winbelt exec 'seq 1000000 > result.txt'`。

这个上限只控制输出，不限制整个进程的内存。需要完整标准输入的命令（如 `sort`、`jq` 和 `xargs`）最多读取 8 MiB，超限时返回错误。流式 `grep` 的单行上限为 8 MiB。文件型和其他非流式内置命令可能额外分配工作内存。

<details>
<summary>Shell 语法与内置命令</summary>

支持 `&&`、`||`、通配符和重定向。依赖 Bash 特有语法的脚本仍需用 Bash 运行。

内置纯 Rust 命令：`grep`、`find`、`jq`、`diff`、`base64`、`xargs`、`rm -rf`（遇 `os error 32` 自动触发 `RmGetList` 诊断）、`head`、`tail`、`cat`、`wc`、`sed`、`sort`、`uniq`、`cut`、`tr`、`tee`、`stat`、`date`、`mktemp`、`which`、`lsof`、`kill`、`pbcopy`、`pbpaste`、`open`。

</details>

<a id="mcp"></a>

## 接入编程助手

可接入 Claude Code、Cursor、Codex、Antigravity、Gemini CLI 和 Windsurf。第一条命令仅预览，第二条会写入 Codex 配置。

```powershell
winbelt setup --apply --dry-run
winbelt setup --apply --target codex
```

支持 `mcpServers` JSON 的客户端也可以手动添加以下配置。请确保编辑器能通过 `PATH` 找到 `winbelt`。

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
<summary>查看全部 18 个 MCP 工具</summary>

| 任务 | MCP 工具 |
|---|---|
| 命令执行 | `winbelt_exec`, `winbelt_sandbox_run` |
| 后台服务 | `winbelt_bg_start`, `winbelt_bg_logs`, `winbelt_bg_send`, `winbelt_bg_stop` |
| 进程与诊断 | `winbelt_find_lock`, `winbelt_ports`, `winbelt_kill_tree`, `winbelt_doctor` |
| 桌面操作 | `winbelt_clipboard_get`, `winbelt_clipboard_set`, `winbelt_windows_list`, `winbelt_window_action`, `winbelt_capture`, `winbelt_ui_tree`, `winbelt_ui_action`, `winbelt_notify` |

</details>

<details>
<summary>MCP 代理、Claude Code 钩子与桌面命令</summary>

通过 `mcp-wrap` 启动其他 stdio 服务，将启动日志与 JSON 消息分开。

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

`winbelt hook install-claude` 安装命令执行前检查和出错后诊断。`winbelt doctor` 可查看环境报告，`winbelt doctor --fix` 会修改部分 Git 配置。

### 可选扩展：桌面语义控制（`winbelt ctl`）

```powershell
winbelt ctl windows
winbelt ctl capture --window "Chrome" -o preview.png
winbelt ctl ui tree --window "Notepad" --depth 4 --json
winbelt ctl ui invoke --window "Calculator" --element "Seven"
winbelt ctl notify "WinBelt" "Build & tests passed!"
```

</details>

<a id="box"></a>

## 隔离运行与回滚预览

第一条使用 AppContainer 隔离运行。第二条在当前目录创建源码快照，再执行你自己的脚本。

```powershell
winbelt box --kernel --no-net --workspace . "echo ready"

winbelt box --snapshot --workspace . "python refactor.py"
winbelt rollback --dry-run
```

> **执行 `winbelt rollback` 前请先核对数量。** 默认选择当前目录的最新快照。完整快照可能删除快照之后新建的文件，包括你自己创建的文件。旧版和不完整快照只恢复已备份文件。

快照最多备份 5,000 个文件，单文件不超过 5 MiB，遍历深度为 8，跳过 `.git`、`node_modules`、`target` 等目录。使用过 `--keep-acl` 时，可以用 `winbelt box --revoke-acl --workspace .` 撤销缓存权限。

<a id="manage"></a>

## 管理开发服务

以监听 3000 端口的 npm 项目为例，WinBelt 会等待本次启动的进程树开始监听。请按实际项目修改端口和启动命令。

```powershell
winbelt bg start --name web --wait-port 3000 -- npm run dev
winbelt bg logs web --tail 80
winbelt ports 3000
winbelt bg stop web
```

会话运行时可以通过 `winbelt bg send web "r" --enter` 发送输入。用 `winbelt lock ./target` 查看文件占用进程，不会结束进程。

<a id="bench"></a>

## v0.4.0 的性能变化

Windows 本机 Release 构建，每项预热 1 次、测量 5 次。吞吐量包含 Python 生产者启动和 `wc -c` 字节校验。峰值工作集取 WinBelt 主进程的最大值，不含 Python 子进程。首行测试中生产者输出第一行后暂停 500 ms。

| 指标 | v0.3.2 | v0.4.0 |
|---|---:|---:|
| 64 MiB 吞吐量中位数 | 327.7 MiB/s | 716.7 MiB/s |
| 64 MiB 主进程峰值工作集 | 266.25 MiB | 10.17 MiB |
| 首行延迟中位数 | 570.8 ms | 60.1 ms |

复测命令为 `cargo build --release --bin winbelt` 和 `python scripts/bench-stream.py --baseline PATH_TO_OLD_EXE`。省略 `--baseline PATH_TO_OLD_EXE` 可单独测当前版本。

查看[性能测试脚本](scripts/bench-stream.py)和[流式管道回归测试](crates/winbelt-cli/tests/streaming.rs)。

<details>
<summary>历史性能数据 · v0.3.1</summary>

基于 Windows 11 x64 使用 [scripts/bench.ps1](scripts/bench.ps1) 实测（**每项 15 次采样 + 2 次预热**，计时前校验各工具输出等价与退出码为 0，`winbelt.exe` v0.3.1 体积 = **2.71 MB**）：

| 测试项目 | **WinBelt**（中位数 / P95） | Git Bash（中位数 / P95） | PowerShell 5.1（中位数 / P95） | PowerShell 7（中位数 / P95） |
|---|---:|---:|---:|---:|
| 三段管道冷启动（`echo \| grep \| tr`） | **9.7 ms / 10.5 ms** | 61.7 ms / 65.9 ms | 204.5 ms / 216.3 ms | 287.3 ms / 293.3 ms |
| 递归源码搜索（`grep -rn` 搜索 `crates/`） | **17.4 ms / 18.6 ms** | 43.3 ms / 51.9 ms | 249.4 ms / 254.1 ms | — |
| 内核 AppContainer 沙箱（`--kernel --no-net --keep-acl`） | **63.2 ms / 66.8 ms** | — | — | — |
| **连续 30 步模拟 AI Agent 会话**（`10× grep + 10× find + 10× head/wc`） | **0.38 s** | 2.17 s（**慢 5.7×**） | 6.28 s（**慢 16.5×**） | — |

</details>

## 参与开发

在 Windows 上使用 Rust stable 构建。集成测试和性能测试还需要 Python。

```powershell
cargo build --release --locked --bin winbelt
cargo test --workspace --locked
python scripts/bench-stream.py
```

<details>
<summary>模块与路线图</summary>

```text
winbelt.exe (~2.74 MiB — CLI + 18 工具统一 MCP Server + Claude Hook 引擎)
├── winbelt-core     Win32 Job Objects、Restart Manager (RmGetList)、IP Helper 端口、UTF-8 与 POSIX 路径
├── winbelt-shell    原生 POSIX 解析器（&& / || / 管道 / 重定向 / glob）+ 纯 Rust Unix/macOS 内建命令
├── winbelt-sandbox  内核 AppContainer（ACL 缓存）、安全快照/回滚、双向 ConPTY + Named Pipe、Hooks、mcp-wrap、doctor
├── winbelt-desktop  可选桌面扩展：Win32 剪贴板、窗口管理、PrintWindow 截图、UIA3 语义树与系统通知
└── winbelt-cli      统一 CLI（全局 --json）、18 工具 MCP stdio Server、多客户端自动接入
```

- **`v0.5.0`**：完善沙箱权限矩阵与隔离边界安全文档。
- **`v1.0.0`**：稳定 CLI / MCP JSON 契约与长期兼容性承诺。

</details>

遇到命令兼容问题，欢迎[提交 Issue](https://github.com/LexianLix/WinBelt/issues/new)。请附 WinBelt 版本、终端、最小复现命令和预期输出，记得隐去密钥与私人路径。

---

[MIT](LICENSE) · [Changelog](CHANGELOG.md) · [Releases](https://github.com/LexianLix/WinBelt/releases) · © LexianLix & WinBelt Contributors
