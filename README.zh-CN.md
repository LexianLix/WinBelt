<div align="center">

# WinBelt

**Windows 上缺失的 AI Agent 原生 Rust 运行时与内核级 Seatbelt 沙箱。**

[English](README.md) | 简体中文

</div>

---

## 为什么做 WinBelt？

Claude Code、Codex、Cursor、Antigravity、Gemini CLI 在 macOS 上丝滑无比，到了 Windows 却频频踩坑。**WinBelt v0.2** 用一个纯 Rust、零运行时依赖的单文件可执行程序（仅 **2.63 MB**），一次性补齐 Windows 缺失的底层基础设施：

### 实测性能（Windows 11 x64，5 次运行中位数）
| 测试项 | **WinBelt** | Git Bash | PowerShell 5.1 | PowerShell 7 |
|---|---:|---:|---:|---:|
| 三段管道冷启动（`echo \| grep \| tr`） | **9.6 ms** | 60.7 ms | 203.0 ms | 286.4 ms |
| 递归源码搜索（`grep -rn`） | **17.1 ms** | 42.4 ms | 249.3 ms | — |
| 端口与进程雷达（`winbelt ports`） | **14.1 ms** | — | — | — |

---

### 核心能力一览

1. **极速 POSIX 原生执行层（`winbelt exec`）**
   - 原生支持 `&&`、`||`、`;`、管道 `|`、重定向 `>`/`2>&1`/`/dev/null`、非引号通配符 glob（`crates/*/Cargo.toml`、`src/**/*.rs`）。
   - 纯 Rust 高速内建命令：`grep`、`find`、`jq`、`diff`、`base64`、`xargs`、`rm -rf`、`head`、`tail`、`cat`、`wc`、`sed`、`sort`、`uniq`、`stat`、`date`、`mktemp`、`which`、`lsof`、`kill`、`pbcopy`、`pbpaste`、`open`。
   - **全链路强制 UTF-8**（自动无损解码 GB18030/CP936 与 CP1252）+ **Win32 Job Object 零僵尸回收** + **`RmGetList` 自动文件锁诊断**。

2. **真·内核级 Windows Seatbelt 沙箱（`winbelt box --kernel`）**
   - 基于 Windows 原生 **AppContainer**（无需管理员权限）：仅对 `--workspace` 授予临时 NTFS ACL（退出自动撤销），内核级阻断读取 `~/.ssh`/`~/.aws` 及工作区外写入；加 `--no-net` 时直接以 0 网络 Capability 启动，**Windows 内核直接拒绝一切 `socket()` 外连**。
   - 同时支持 Win32 Job Object 内存/CPU/进程数/超时硬上限、`--ro` 只读、`--clean-env` 去密钥、执行前后文件变更审计。

3. **原生 Win32 ConPTY 后台开发服务托管（`winbelt bg`）**
   - 基于 `CreatePseudoConsole` 启动 `npm run dev`、`uvicorn`、`cargo watch`：自动清洗 ANSI 转义码、支持 `--wait-port` / `--wait-regex` 等待服务就绪再返回、`winbelt bg logs` 随时拉日志、`winbelt bg stop` 一键零残留回收整棵进程树。

4. **MCP 护盾 & 自愈配置（`mcp-wrap` / `doctor --fix` / `setup --apply`）**
   - `winbelt mcp-wrap`：包装 `.cmd`/`npx`/`uvx` MCP Server，彻底消灭黑框闪屏、CRLF/BOM 断连与僵尸子进程。
   - `winbelt doctor --fix`：一键自动修复常见 Git/UTF-8 坑（`core.longpaths`、`core.autocrlf`、`core.quotepath`）。
   - `winbelt setup --apply`：自动探测并备份配置，一键接入 Claude Code、Cursor、Codex、Antigravity、Gemini CLI、Windsurf 并安装全局 `SKILL.md`。

5. **AppleScript for Windows 桌面语义层（`winbelt ctl`）**
   - 纯 `windows-rs` 毫秒级控制：剪贴板文本/图片导出、窗口管理、后台 `PrintWindow` 无抢焦 PNG 截图、UIA3 无障碍语义树查看与控件调用、原生系统通知。

---

## 快速上手

```powershell
# 源码编译安装到全局 PATH
cargo install --path crates/winbelt-cli

# 自检并一键修复 Git/UTF-8 常见坑
winbelt doctor --fix

# 预览并自动写入各 AI 客户端 MCP 配置 + 安装 SKILL.md
winbelt setup --apply --dry-run
winbelt setup --apply
```

所有命令均支持全局 `--json` 输出，并内置 **`winbelt mcp`** 统一 JSON-RPC 2.0 MCP Server（暴露 **17 个原生工具**）。

## 开源协议

MIT License
