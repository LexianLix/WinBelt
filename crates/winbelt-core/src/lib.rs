pub mod capture;
pub mod config;
pub mod encoding;
pub mod job;
pub mod lock;
pub mod path;
pub mod process;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum WinBeltError {
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Windows API error in {op}: {message}")]
    Win32 { op: &'static str, message: String },

    #[error("Invalid path: {0}")]
    InvalidPath(String),

    #[error("Process {pid} not found or access denied: {reason}")]
    ProcessAccess { pid: u32, reason: String },

    #[error("Configuration error: {0}")]
    Config(String),

    #[error("{0}")]
    Message(String),
}

pub type Result<T> = std::result::Result<T, WinBeltError>;
