use encoding_rs::{GB18030, WINDOWS_1252};
use windows::Win32::System::Console::{SetConsoleCP, SetConsoleOutputCP};

/// UTF-8 Windows codepage identifier (`CP_UTF8`).
pub const CP_UTF8: u32 = 65001;

/// Switch the attached Windows console input/output codepages to UTF-8.
/// Safe to call when running headless or with redirected stdio (errors are ignored).
pub fn init_utf8_console() {
    unsafe {
        let _ = SetConsoleOutputCP(CP_UTF8);
        let _ = SetConsoleCP(CP_UTF8);
    }
}

/// Decode raw stdout/stderr bytes from Windows child processes into clean UTF-8.
///
/// Strategy:
/// 1. Fast path: valid UTF-8 (strips leading UTF-8 BOM if present).
/// 2. UTF-16LE with BOM (common with some legacy Windows tools like `wmic` or PowerShell redirection).
/// 3. Fallback: try GB18030 (superset of GBK/CP936, eliminates Chinese Windows mojibake);
///    if GB18030 had replacement errors, fall back to Windows-1252; finally lossy UTF-8.
pub fn decode_windows_bytes(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }

    // UTF-8 BOM
    let trimmed = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);

    // UTF-16LE BOM
    if trimmed.len() >= 2 && trimmed[0] == 0xFF && trimmed[1] == 0xFE {
        let units: Vec<u16> = trimmed[2..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&units);
    }

    if let Ok(s) = std::str::from_utf8(trimmed) {
        return s.to_owned();
    }

    // Try GB18030 (handles CP936/GBK Chinese Windows system tools cleanly).
    let (decoded_gb, _, had_gb_errors) = GB18030.decode(trimmed);
    if !had_gb_errors {
        return decoded_gb.into_owned();
    }

    // Fallback to Windows-1252 (Western European CP1252 tools).
    let (decoded_1252, _, had_1252_errors) = WINDOWS_1252.decode(trimmed);
    if !had_1252_errors {
        return decoded_1252.into_owned();
    }

    String::from_utf8_lossy(trimmed).into_owned()
}

/// Normalize Windows `\r\n` and lone `\r` line endings into clean Unix `\n`.
pub fn normalize_newlines(input: &str) -> String {
    if !input.contains('\r') {
        return input.to_owned();
    }
    input.replace("\r\n", "\n").replace('\r', "\n")
}

/// Standard UTF-8 environment overrides injected into spawned child processes so
/// Python, Git, Rust, Node, and CLI tools emit clean UTF-8 without ANSI mojibake.
pub fn utf8_env_overrides() -> &'static [(&'static str, &'static str)] {
    &[
        ("PYTHONUTF8", "1"),
        ("PYTHONIOENCODING", "utf-8"),
        ("LANG", "C.UTF-8"),
        ("LC_ALL", "C.UTF-8"),
        ("GIT_PAGER", "cat"),
        ("PAGER", "cat"),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_utf8_and_strips_bom() {
        let raw = b"\xEF\xBB\xBFhello \xE4\xB8\x96\xE7\x95\x8C";
        assert_eq!(decode_windows_bytes(raw), "hello 世界");
    }

    #[test]
    fn decodes_gbk_chinese_without_mojibake() {
        // "中文测试" in GBK/CP936
        let gbk = [0xD6, 0xD0, 0xCE, 0xC4, 0xB2, 0xE2, 0xCA, 0xD4];
        assert_eq!(decode_windows_bytes(&gbk), "中文测试");
    }

    #[test]
    fn normalizes_crlf() {
        assert_eq!(normalize_newlines("a\r\nb\r\nc"), "a\nb\nc");
    }
}
