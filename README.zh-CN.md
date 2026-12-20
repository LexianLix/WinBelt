<div align="center">

# WinBelt

**Windows 上缺失的 AI Agent 原生 Rust 运行时与 Seatbelt 沙箱。**

[English](README.md) | 简体中文

</div>

---

## 为什么做 WinBelt？

Claude Code、Codex、Cursor、Antigravity、Gemini CLI 在 macOS 上丝滑无比，到了 Windows 却频频踩坑。**WinBelt** 用一个纯 Rust、零运行时依赖的单文件可执行程序（约 3 MB），一次性补齐 Windows 缺失的三层基础设施：

1. **极速 POSIX 原生执行层（`winbelt exec`）**
   - 内置轻量 POSIX 解析器（`&&`、`||`、`;`、管道 `|`、重定向 `>`/`2>&1`/`/dev/null`、环境变量展开）。
   - 纯 Rust 高速内建命令：`grep`、`find`、`rm -rf`、`head`、`tail`、`cat`、`wc`、`sed`、`sort`、`uniq`、`which`、`lsof`、`kill`、`pbcopy`、`pbpaste`、`open`——告别 PowerShell 5.1 语法报错与 Git Bash 冷启动卡顿。
   - **全链路强制 UTF-8**（自动无损解码 GB18030/CP936 与 CP1252，彻底消灭中文乱码）。
   - **Win32 Job Object 进程树托管**（`KILL_ON_JOB_CLOSE`），超时或取消瞬间清干净所有子孙进程，零僵尸端口。
   - **Win32 Restart Manager 文件锁诊断**（`winbelt lock`）：遇到 `os error 32` / `Access Denied` 时瞬间揪出占用 `target/` 或 `node_modules/` 的精确 PID 与程序路径，支持 `--kill` 一键释放。

2. **原生 Windows Seatbelt 沙箱 & MCP 护盾（`winbelt box` / `winbelt mcp-wrap` / `winbelt doctor`）**
   - `winbelt box`：基于 Win32 Job Object（内存/CPU/进程数/超时硬上限）+ `CreateRestrictedToken`（去权令牌）+ 工作区写入边界 + `--ro` 只读 / `--clean-env` 去密钥 / `--no-net` 断网代理 + 执行前后文件变更审计。
   - `winbelt mcp-wrap`：包装 Windows 下 `.cmd` / `npx` / `uvx` MCP Server——`CREATE_NO_WINDOW` 彻底消除黑框闪屏、清洗 `\r\n`/BOM、把意外打印到 stdout 的日志自动分流到 stderr 防止 JSON-RPC 断连、退出自动回收子进程树。
   - `winbelt doctor`：一键体检长路径（`LongPathsEnabled`）、开发者模式、系统 UTF-8、Git 配置与开发工具链。

3. **AppleScript for Windows 桌面语义层（`winbelt ctl`）**
   - 纯 `windows-rs` 毫秒级控制：剪贴板文本/图片导出、窗口枚举与焦点控制、后台 `PrintWindow` 无抢焦截图、UIA3 无障碍语义树查看与控件调用、原生系统通知。

---

## 快速上手

```powershell
# 源码编译安装
cargo install --path crates/winbelt-cli

# 一键输出 MCP 配置并安装 SKILL.md
winbelt setup --install-skill

# 体验各核心命令
winbelt doctor
winbelt exec 'echo "你好 WinBelt" | grep WinBelt && lsof -i'
winbelt lock ./target
winbelt ports 3000
winbelt box --workspace . --max-mem-mb 1024 "cargo test"
winbelt ctl windows
```

所有命令均支持全局 `--json` 输出，并内置 **`winbelt mcp`** 统一 JSON-RPC 2.0 MCP Server（暴露 14 个原生工具），一次配置即可接入 Claude Code、Codex、Cursor、Antigravity、Gemini CLI。

## 开源协议

MIT License
