<div align="center">

# WinBelt

**Windows 上缺失的 AI Agent 原生 Rust 运行时与内核级 Seatbelt 沙箱。**

[English](README.md) | 简体中文

<br/>

<img src="assets/hero-compare.svg" alt="Vanilla Windows vs WinBelt 对比" width="900" />

</div>

---

## 一行命令安装

```powershell
# PowerShell 一键安装（自动下载 Release、校验 SHA256、写入用户 PATH）
irm https://raw.githubusercontent.com/LexianLix/WinBelt/main/install.ps1 | iex

# Cargo 直接从 crates.io 安装
cargo install winbelt
```

安装后 5 秒完成本机 AI 开发环境配置：

```powershell
winbelt doctor --fix              # 体检并一键修复 Windows Git / UTF-8 常见坑
winbelt setup --apply             # 自动备份并接入 Claude Code / Cursor / Codex / Antigravity / Gemini CLI + SKILL.md
winbelt hook install-claude       # 启用 Claude Code PreToolUse 安全防线 & PostToolUse 自动查锁/查端口
```

---

## 实测性能（Windows 11 x64，5 次运行中位数）
| 测试项 | **WinBelt** | Git Bash | PowerShell 5.1 | PowerShell 7 |
|---|---:|---:|---:|---:|
| 三段管道冷启动（`echo \| grep \| tr`） | **9.6 ms** | 60.7 ms | 203.0 ms | 286.4 ms |
| 递归源码搜索（`grep -rn`） | **17.1 ms** | 42.4 ms | 249.3 ms | — |
| 端口与进程雷达（`winbelt ports`） | **14.1 ms** | — | — | — |
| 内核 AppContainer 沙箱（`--kernel --keep-acl`） | **66.6 ms** | — | — | — |

---

## 回滚注意事项

`winbelt rollback` 默认只选择当前目录的最新快照。可用 `--workspace 路径` 或快照 ID 指定目标。建议先运行 `winbelt rollback --dry-run` 预览恢复和删除数量。完整快照回滚时会清理范围内的新增文件，包括你自己创建的文件。

快照最多保存 5,000 个文件，单个文件不超过 5 MiB，遍历深度为 8，跳过 `.git`、`target`、`node_modules` 等目录。旧版及不完整快照只恢复已备份文件，保留新增文件。

## 核心能力（v0.3.1 · 单文件 ~2.7 MB）

1. **极速 POSIX 原生执行层（`winbelt exec`）**：原生 `&&`/`||`/管道/重定向/非引号 glob 通配符，纯 Rust 内建 `grep`、`find`、`jq`、`diff`、`base64`、`xargs`、`rm -rf`、`sed`、`lsof`、`kill`、`pbcopy`、`pbpaste`、`open`，全链路强制 UTF-8 + Job Object 零僵尸回收。
2. **真·内核级 Windows Seatbelt + 后悔药（`winbelt box --kernel` / `winbelt rollback`）**：Windows 原生 **AppContainer**（无需管理员权限）内核级隔离文件系统与网络（`--no-net` 0 Capability 内核直拒 `socket()`），支持 `--keep-acl` 缓存加速、`--revoke-acl` 撤销、以及 `--snapshot` + `winbelt rollback` 一键回滚 AI 误改。
3. **双向交互式 Win32 ConPTY 后台托管（`winbelt bg`）**：`bg start --wait-port` / `bg logs`（自动清洗 ANSI）/ **`bg send`**（通过 Windows Named Pipe 向运行中的服务/REPL 发送按键或 Ctrl-C）/ `bg stop` 零残留整树回收。
4. **Claude Code 原生 Hook 引擎（`winbelt hook`）**：`PreToolUse` 自动拦截读取 `~/.ssh`、删系统目录等高危指令；`PostToolUse` 检测到 `os error 32` 或 `EADDRINUSE` 时自动运行 `RmGetList` / `IP Helper`，把占用进程 PID 与一键释放命令直接注入给 AI。
5. **MCP 护盾 & 桌面语义控制（`mcp-wrap` / `ctl` / 18 个统一 MCP 工具）**：无黑框 `.cmd`/`npx`/`uvx` MCP 代理、Win32 剪贴板/窗口/后台 `PrintWindow` 截图/UIA3 无障碍树/原生通知。

## 开源协议

MIT License
