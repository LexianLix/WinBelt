use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::os::windows::process::CommandExt;
use std::process::Command;
use winbelt_core::process::list_ports;
use winbelt_shell::builtins::resolve_executable;
use windows::Win32::System::Registry::{
    HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_DWORD, RegCloseKey, RegGetValueW, RegOpenKeyExW,
};
use windows::core::PCWSTR;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorCheck {
    pub id: String,
    pub title: String,
    pub status: String, // "ok" | "warn" | "fail"
    pub detail: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorReport {
    pub platform: String,
    pub summary: DoctorSummary,
    pub checks: Vec<DoctorCheck>,
    pub toolchain: BTreeMap<String, Option<String>>,
    pub active_dev_ports: Vec<u16>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorSummary {
    pub ok: usize,
    pub warn: usize,
    pub fail: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DoctorFixReport {
    pub applied: Vec<String>,
    pub manual_required: Vec<String>,
    pub report_after: DoctorReport,
}

/// Automatically apply safe user-scope fixes (Git longpaths, autocrlf, quotepath)
/// and list any system-level checks that require Administrator privileges.
pub fn run_doctor_fix() -> DoctorFixReport {
    let before = run_doctor();
    let mut applied = Vec::new();
    let mut manual_required = Vec::new();

    let git = resolve_executable("git", &BTreeMap::new());
    for check in &before.checks {
        if check.status == "ok" {
            continue;
        }
        match check.id.as_str() {
            "git_longpaths" => {
                if let Some(ref g) = git
                    && run_git_set(g, "core.longpaths", "true")
                {
                    applied.push("git config --global core.longpaths true".to_owned());
                }
            }
            "git_autocrlf" => {
                if let Some(ref g) = git
                    && run_git_set(g, "core.autocrlf", "input")
                {
                    applied.push("git config --global core.autocrlf input".to_owned());
                }
            }
            "git_quotepath" => {
                if let Some(ref g) = git
                    && run_git_set(g, "core.quotepath", "false")
                {
                    applied.push("git config --global core.quotepath false".to_owned());
                }
            }
            _ => {
                if let Some(ref hint) = check.fix_hint {
                    manual_required.push(format!("{}: {hint}", check.title));
                }
            }
        }
    }

    let report_after = run_doctor();
    DoctorFixReport {
        applied,
        manual_required,
        report_after,
    }
}

fn run_git_set(git: &std::path::Path, key: &str, value: &str) -> bool {
    Command::new(git)
        .args(["config", "--global", key, value])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

pub fn run_doctor() -> DoctorReport {
    let mut checks = Vec::new();

    // 1. Windows LongPathsEnabled
    let long_paths = read_hklm_dword(
        r"SYSTEM\CurrentControlSet\Control\FileSystem",
        "LongPathsEnabled",
    );
    checks.push(match long_paths {
        Some(1) => DoctorCheck {
            id: "long_paths".into(),
            title: "Win32 Long Paths (>260 chars)".into(),
            status: "ok".into(),
            detail: "Enabled (LongPathsEnabled = 1)".into(),
            fix_hint: None,
        },
        _ => DoctorCheck {
            id: "long_paths".into(),
            title: "Win32 Long Paths (>260 chars)".into(),
            status: "warn".into(),
            detail: "Disabled (legacy 260-char MAX_PATH limit can break deep node_modules/cargo builds)".into(),
            fix_hint: Some(
                r#"Run as Admin: reg add "HKLM\SYSTEM\CurrentControlSet\Control\FileSystem" /v LongPathsEnabled /t REG_DWORD /d 1 /f"#.into(),
            ),
        },
    });

    // 2. Developer Mode (unprivileged symlinks)
    let dev_mode = read_hklm_dword(
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\AppModelUnlock",
        "AllowDevelopmentWithoutDevLicense",
    );
    checks.push(match dev_mode {
        Some(1) => DoctorCheck {
            id: "dev_mode".into(),
            title: "Windows Developer Mode (unprivileged symlinks)".into(),
            status: "ok".into(),
            detail: "Enabled (pnpm, git, and AI agents can create symlinks without UAC)".into(),
            fix_hint: None,
        },
        _ => DoctorCheck {
            id: "dev_mode".into(),
            title: "Windows Developer Mode (unprivileged symlinks)".into(),
            status: "warn".into(),
            detail: "Disabled (symlinks require Administrator privileges)".into(),
            fix_hint: Some(
                "Enable in Settings -> System -> For developers -> Developer Mode".into(),
            ),
        },
    });

    // 3. System ANSI Codepage / UTF-8
    let acp = unsafe { windows::Win32::Globalization::GetACP() };
    checks.push(if acp == 65001 {
        DoctorCheck {
            id: "utf8_acp".into(),
            title: "System UTF-8 Codepage".into(),
            status: "ok".into(),
            detail: "Active Codepage is 65001 (UTF-8)".into(),
            fix_hint: None,
        }
    } else {
        DoctorCheck {
            id: "utf8_acp".into(),
            title: "System UTF-8 Codepage".into(),
            status: "warn".into(),
            detail: format!(
                "System codepage is CP{acp} (non-UTF-8 tools may output mojibake; WinBelt auto-normalizes this inside `winbelt exec`)"
            ),
            fix_hint: Some(
                "Optional: Settings -> Time & Language -> Administrative language settings -> Beta: Use Unicode UTF-8".into(),
            ),
        }
    });

    // 4. Git configuration (`core.longpaths`, `core.autocrlf`, `core.quotepath`)
    if let Some(git_path) = resolve_executable("git", &BTreeMap::new()) {
        let autocrlf = query_git_config(&git_path, "core.autocrlf");
        let git_longpaths = query_git_config(&git_path, "core.longpaths");
        let quotepath = query_git_config(&git_path, "core.quotepath");

        checks.push(if git_longpaths.as_deref() == Some("true") {
            DoctorCheck {
                id: "git_longpaths".into(),
                title: "Git core.longpaths".into(),
                status: "ok".into(),
                detail: "true".into(),
                fix_hint: None,
            }
        } else {
            DoctorCheck {
                id: "git_longpaths".into(),
                title: "Git core.longpaths".into(),
                status: "warn".into(),
                detail: format!(
                    "Currently '{}'",
                    git_longpaths.as_deref().unwrap_or("unset")
                ),
                fix_hint: Some("git config --global core.longpaths true".into()),
            }
        });

        checks.push(if autocrlf.as_deref() == Some("true") {
            DoctorCheck {
                id: "git_autocrlf".into(),
                title: "Git core.autocrlf".into(),
                status: "warn".into(),
                detail: "true (can rewrite shell scripts/diffs to CRLF and confuse AI patch apply)"
                    .into(),
                fix_hint: Some("git config --global core.autocrlf input".into()),
            }
        } else {
            DoctorCheck {
                id: "git_autocrlf".into(),
                title: "Git core.autocrlf".into(),
                status: "ok".into(),
                detail: format!(
                    "Currently '{}'",
                    autocrlf.as_deref().unwrap_or("unset/false")
                ),
                fix_hint: None,
            }
        });

        if quotepath.as_deref() != Some("false") {
            checks.push(DoctorCheck {
                id: "git_quotepath".into(),
                title: "Git core.quotepath (Unicode filenames)".into(),
                status: "warn".into(),
                detail: "Non-ASCII paths are octal-escaped in `git status`".into(),
                fix_hint: Some("git config --global core.quotepath false".into()),
            });
        } else {
            checks.push(DoctorCheck {
                id: "git_quotepath".into(),
                title: "Git core.quotepath (Unicode filenames)".into(),
                status: "ok".into(),
                detail: "false (clean Unicode paths in git output)".into(),
                fix_hint: None,
            });
        }
    } else {
        checks.push(DoctorCheck {
            id: "git_missing".into(),
            title: "Git CLI".into(),
            status: "fail".into(),
            detail: "git not found on PATH".into(),
            fix_hint: Some("winget install Git.Git".into()),
        });
    }

    // 5. PowerShell 7 vs 5.1 check
    let has_pwsh = resolve_executable("pwsh", &BTreeMap::new()).is_some();
    checks.push(if has_pwsh {
        DoctorCheck {
            id: "pwsh".into(),
            title: "PowerShell 7+ (pwsh)".into(),
            status: "ok".into(),
            detail: "pwsh is installed (supports && / || and UTF-8 defaults)".into(),
            fix_hint: None,
        }
    } else {
        DoctorCheck {
            id: "pwsh".into(),
            title: "PowerShell 7+ (pwsh)".into(),
            status: "warn".into(),
            detail: "Only legacy Windows PowerShell 5.1 found (WinBelt's native POSIX shell works without it, but pwsh is recommended)".into(),
            fix_hint: Some("winget install Microsoft.PowerShell".into()),
        }
    });

    // 6. Probe essential AI-dev toolchain binaries
    let empty_env = BTreeMap::new();
    let mut toolchain = BTreeMap::new();
    for tool in [
        "git", "rg", "fd", "node", "npm", "npx", "python", "uv", "cargo", "pwsh",
    ] {
        toolchain.insert(
            tool.to_owned(),
            resolve_executable(tool, &empty_env).map(|p| p.display().to_string()),
        );
    }

    // 7. Active common dev ports
    let active_dev_ports = list_ports(None, true)
        .unwrap_or_default()
        .into_iter()
        .filter(|e| matches!(e.local_port, 3000..=3010 | 4000..=4010 | 5173..=5180 | 8000..=8090 | 9000..=9010))
        .map(|e| e.local_port)
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();

    let ok = checks.iter().filter(|c| c.status == "ok").count();
    let warn = checks.iter().filter(|c| c.status == "warn").count();
    let fail = checks.iter().filter(|c| c.status == "fail").count();

    DoctorReport {
        platform: format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        summary: DoctorSummary { ok, warn, fail },
        checks,
        toolchain,
        active_dev_ports,
    }
}

fn read_hklm_dword(subkey: &str, value_name: &str) -> Option<u32> {
    let sub_w: Vec<u16> = subkey.encode_utf16().chain(Some(0)).collect();
    let val_w: Vec<u16> = value_name.encode_utf16().chain(Some(0)).collect();
    unsafe {
        let mut hkey = HKEY::default();
        if RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(sub_w.as_ptr()),
            Some(0),
            KEY_READ,
            &mut hkey,
        )
        .is_err()
        {
            return None;
        }
        let mut data: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        let ok = RegGetValueW(
            hkey,
            PCWSTR::null(),
            PCWSTR(val_w.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut _ as *mut _),
            Some(&mut size),
        )
        .is_ok();
        let _ = RegCloseKey(hkey);
        if ok { Some(data) } else { None }
    }
}

fn query_git_config(git: &std::path::Path, key: &str) -> Option<String> {
    let out = Command::new(git)
        .args(["config", "--get", key])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let val = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if val.is_empty() { None } else { Some(val) }
}
