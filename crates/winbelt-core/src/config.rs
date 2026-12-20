use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WinBeltConfig {
    #[serde(default = "default_timeout_secs")]
    pub default_timeout_secs: u64,

    #[serde(default = "default_memory_limit_mb")]
    pub default_memory_limit_mb: u64,

    #[serde(default)]
    pub protected_paths: Vec<String>,
}

fn default_timeout_secs() -> u64 {
    120
}

fn default_memory_limit_mb() -> u64 {
    2048
}

impl Default for WinBeltConfig {
    fn default() -> Self {
        Self {
            default_timeout_secs: default_timeout_secs(),
            default_memory_limit_mb: default_memory_limit_mb(),
            protected_paths: vec![
                "~/.ssh".to_owned(),
                "~/.aws".to_owned(),
                "~/.gnupg".to_owned(),
                "~/.kube".to_owned(),
            ],
        }
    }
}

impl WinBeltConfig {
    /// Load `winbelt.toml` from `cwd` (walking up parents) or `%USERPROFILE%\.winbelt\config.toml`.
    /// Falls back cleanly to defaults if no config file exists.
    pub fn load(cwd: &Path) -> Self {
        let mut cur = Some(cwd);
        while let Some(dir) = cur {
            let candidate = dir.join("winbelt.toml");
            if candidate.is_file()
                && let Ok(content) = std::fs::read_to_string(&candidate)
                && let Ok(cfg) = toml::from_str::<Self>(&content)
            {
                return cfg;
            }
            cur = dir.parent();
        }

        if let Some(home) = crate::path::home_dir() {
            let global = home.join(".winbelt").join("config.toml");
            if global.is_file()
                && let Ok(content) = std::fs::read_to_string(&global)
                && let Ok(cfg) = toml::from_str::<Self>(&content)
            {
                return cfg;
            }
        }

        Self::default()
    }
}
