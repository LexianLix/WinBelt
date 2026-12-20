use std::path::{Component, Path, PathBuf};

/// Translate common POSIX-style paths emitted by AI coding agents into native Windows paths.
///
/// Supported translations:
/// - `/dev/null` -> `NUL`
/// - `/tmp` or `/tmp/...` -> `%TEMP%` / `%TEMP%\...`
/// - `~` or `~/...` -> `%USERPROFILE%` / `%USERPROFILE%\...`
/// - `/c/...` or `/mnt/c/...` (Git Bash / WSL style drive mounts) -> `C:\...`
/// - Forward slashes converted to Windows backslashes where appropriate.
pub fn translate_posix_path(raw: &str, cwd: &Path) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed == "/dev/null" {
        return PathBuf::from("NUL");
    }

    // Home directory expansion: `~` or `~/foo` or `~\foo`
    if (trimmed == "~" || trimmed.starts_with("~/") || trimmed.starts_with("~\\"))
        && let Some(home) = home_dir()
    {
        let rest = trimmed
            .strip_prefix("~/")
            .or_else(|| trimmed.strip_prefix("~\\"))
            .unwrap_or("");
        if rest.is_empty() {
            return home;
        }
        return home.join(rest.replace('/', "\\"));
    }

    // `/tmp` or `/tmp/...`
    if trimmed == "/tmp" || trimmed.starts_with("/tmp/") {
        let tmp = std::env::temp_dir();
        let rest = trimmed.strip_prefix("/tmp/").unwrap_or("");
        return if rest.is_empty() {
            tmp
        } else {
            tmp.join(rest.replace('/', "\\"))
        };
    }

    // WSL style `/mnt/c/...`
    if let Some(rest) = trimmed.strip_prefix("/mnt/")
        && let Some(win) = parse_drive_prefix(rest)
    {
        return win;
    }

    // Git Bash / MSYS2 style `/c/...` or `/d`
    if let Some(rest) = trimmed.strip_prefix('/')
        && let Some(win) = parse_drive_prefix(rest)
    {
        return win;
    }

    let normalized = trimmed.replace('/', "\\");
    let path = PathBuf::from(&normalized);
    if path.is_absolute() {
        clean_lexically(&path)
    } else {
        clean_lexically(&cwd.join(path))
    }
}

fn parse_drive_prefix(rest: &str) -> Option<PathBuf> {
    let bytes = rest.as_bytes();
    if bytes.is_empty() || !bytes[0].is_ascii_alphabetic() {
        return None;
    }
    let drive = (bytes[0] as char).to_ascii_uppercase();
    if bytes.len() == 1 {
        return Some(PathBuf::from(format!("{drive}:\\")));
    }
    if bytes[1] == b'/' || bytes[1] == b'\\' {
        let tail = &rest[2..];
        return Some(PathBuf::from(format!(
            "{drive}:\\{}",
            tail.replace('/', "\\")
        )));
    }
    None
}

/// Return the current user's home directory on Windows.
pub fn home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

/// Convert a path into a Windows extended-length (`\\?\...`) path when needed to bypass
/// the legacy 260-character `MAX_PATH` limit during file operations.
pub fn to_extended_length_path(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s.starts_with(r"\\?\") || s.eq_ignore_ascii_case("NUL") {
        return path.to_path_buf();
    }
    if s.len() < 240 {
        return path.to_path_buf();
    }
    if let Some(unc) = s.strip_prefix(r"\\") {
        PathBuf::from(format!(r"\\?\UNC\{unc}"))
    } else {
        PathBuf::from(format!(r"\\?\{s}"))
    }
}

/// Strip the Windows verbatim `\\?\` prefix for clean human & JSON display.
pub fn strip_verbatim_prefix(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if let Some(unc) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{unc}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

/// Lexically normalize `.` and `..` without touching the filesystem.
pub fn clean_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Check whether `target` is lexically/canonically contained inside `root`.
/// Resolves symlinks if `target` (or its closest existing ancestor) exists on disk.
pub fn is_within_dir(target: &Path, root: &Path) -> bool {
    let canon_root = std::fs::canonicalize(root)
        .map(|p| strip_verbatim_prefix(&p))
        .unwrap_or_else(|_| clean_lexically(root));

    let canon_target = resolve_existing_or_ancestor(target);

    let root_norm = canon_root.to_string_lossy().to_ascii_lowercase();
    let target_norm = canon_target.to_string_lossy().to_ascii_lowercase();

    if target_norm == root_norm {
        return true;
    }

    let prefix = if root_norm.ends_with('\\') {
        root_norm
    } else {
        format!("{root_norm}\\")
    };
    target_norm.starts_with(&prefix)
}

fn resolve_existing_or_ancestor(path: &Path) -> PathBuf {
    if let Ok(c) = std::fs::canonicalize(path) {
        return strip_verbatim_prefix(&c);
    }
    let mut suffix = Vec::new();
    let mut cur = path;
    while let Some(parent) = cur.parent() {
        if let Some(name) = cur.file_name() {
            suffix.push(name.to_os_string());
        }
        if let Ok(c) = std::fs::canonicalize(parent) {
            let mut base = strip_verbatim_prefix(&c);
            for part in suffix.into_iter().rev() {
                base.push(part);
            }
            return clean_lexically(&base);
        }
        cur = parent;
    }
    clean_lexically(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translates_git_bash_and_wsl_paths() {
        let cwd = Path::new(r"C:\work");
        assert_eq!(
            translate_posix_path("/c/Users/dev/app", cwd),
            PathBuf::from(r"C:\Users\dev\app")
        );
        assert_eq!(
            translate_posix_path("/mnt/d/project/WinBelt", cwd),
            PathBuf::from(r"D:\project\WinBelt")
        );
        assert_eq!(translate_posix_path("/dev/null", cwd), PathBuf::from("NUL"));
    }

    #[test]
    fn detects_path_containment() {
        let root = std::env::temp_dir();
        let inside = root.join("winbelt_test_child").join("file.txt");
        let escaped = root.join("..").join("outside.txt");
        assert!(is_within_dir(&inside, &root));
        assert!(!is_within_dir(&escaped, &root));
    }
}
