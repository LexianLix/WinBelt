pub mod builtins;
pub mod builtins_extra;
pub mod executor;
pub mod parser;

pub const DEFAULT_OUTPUT_BYTES: usize = 8 * 1024 * 1024;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use winbelt_core::job::JobLimits;
use winbelt_core::lock::FileLockHolder;

#[derive(Debug, Clone)]
pub struct ExecOptions {
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    /// Combined byte budget for the script's terminal stdout and stderr.
    pub max_output_bytes: usize,
    /// Forward terminal output as it arrives instead of returning captured strings.
    pub live_output: bool,
    pub timeout_ms: Option<u64>,
    pub job_limits: JobLimits,
    /// Optional workspace boundary for builtins (`rm`, `mv`, `cp`, redirects).
    /// When set, any mutating write outside this root is rejected.
    pub write_root: Option<PathBuf>,
    /// When true, deny all mutating operations in builtins and redirects.
    pub read_only: bool,
    /// Normalize `\r\n` to `\n` in captured output (default: true).
    pub normalize_crlf: bool,
}

impl Default for ExecOptions {
    fn default() -> Self {
        Self {
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            env: BTreeMap::new(),
            max_output_bytes: DEFAULT_OUTPUT_BYTES,
            live_output: false,
            timeout_ms: Some(120_000),
            job_limits: JobLimits::default(),
            write_root: None,
            read_only: false,
            normalize_crlf: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    #[serde(default)]
    pub output_truncated: bool,
    pub timed_out: bool,
    pub duration_ms: u64,
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lock_diagnostics: Vec<FileLockHolder>,
}

/// Execute a POSIX-style command string natively on Windows using pure-Rust builtins
/// and Job-Object-guarded external processes with forced UTF-8.
pub fn run_command_str(script: &str, opts: &ExecOptions) -> winbelt_core::Result<ExecResult> {
    executor::execute_script(script, opts)
}
