use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use winbelt_core::encoding::decode_windows_bytes;
use winbelt_core::path::to_extended_length_path;

use crate::builtins::{BuiltinContext, BuiltinOutput};

pub fn is_extra_builtin(cmd: &str) -> bool {
    matches!(cmd, "jq" | "diff" | "base64" | "stat" | "date" | "mktemp")
}

pub fn run_extra_builtin(
    cmd: &str,
    args: &[String],
    ctx: &mut BuiltinContext<'_>,
) -> BuiltinOutput {
    match cmd {
        "jq" => b_jq(args, ctx),
        "diff" => b_diff(args, ctx),
        "base64" => b_base64(args, ctx),
        "stat" => b_stat(args, ctx),
        "date" => b_date(args),
        "mktemp" => b_mktemp(args, ctx),
        _ => BuiltinOutput {
            exit_code: 127,
            stderr: format!("Unknown builtin: {cmd}\n"),
            ..Default::default()
        },
    }
}

/// Pure-Rust `jq`-lite covering the queries AI agents reach for constantly:
/// `.`, `.foo.bar`, `.arr[0]`, `.arr[]`, `keys`, `length`, `type`, pipes `.a | length`,
/// flags `-r` (raw strings), `-c` (compact), `-e` (exit 1 on null/false).
fn b_jq(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut raw_output = false;
    let mut compact = false;
    let mut exit_status = false;
    let mut filter: Option<String> = None;
    let mut files: Vec<PathBuf> = Vec::new();

    for a in args {
        if a.starts_with('-') && a.len() > 1 && filter.is_none() {
            for c in a[1..].chars() {
                match c {
                    'r' => raw_output = true,
                    'c' => compact = true,
                    'e' => exit_status = true,
                    _ => {}
                }
            }
        } else if filter.is_none() {
            filter = Some(a.clone());
        } else {
            files.push(ctx.resolve(a));
        }
    }

    let filter_str = filter.unwrap_or_else(|| ".".to_owned());
    let inputs: Vec<String> = if files.is_empty() {
        vec![ctx.stdin.to_owned()]
    } else {
        let mut list = Vec::new();
        for f in files {
            match fs::read(to_extended_length_path(&f)) {
                Ok(b) => list.push(decode_windows_bytes(&b)),
                Err(e) => {
                    return BuiltinOutput {
                        exit_code: 2,
                        stderr: format!("jq: {}: {e}\n", f.display()),
                        ..Default::default()
                    };
                }
            }
        }
        list
    };

    let mut out = String::new();
    let mut last_truthy = true;

    for raw_json in inputs {
        let trimmed = raw_json.trim();
        if trimmed.is_empty() {
            continue;
        }
        let doc: Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(e) => {
                return BuiltinOutput {
                    exit_code: 4,
                    stderr: format!("jq: parse error: {e}\n"),
                    ..Default::default()
                };
            }
        };

        let results = match eval_jq_pipeline(&doc, &filter_str) {
            Ok(vals) => vals,
            Err(e) => {
                return BuiltinOutput {
                    exit_code: 3,
                    stderr: format!("jq: {e}\n"),
                    ..Default::default()
                };
            }
        };

        for val in results {
            last_truthy = !matches!(val, Value::Null | Value::Bool(false));
            if raw_output && let Value::String(s) = val {
                out.push_str(&s);
                out.push('\n');
            } else if compact {
                out.push_str(&serde_json::to_string(&val).unwrap_or_default());
                out.push('\n');
            } else {
                out.push_str(&serde_json::to_string_pretty(&val).unwrap_or_default());
                out.push('\n');
            }
        }
    }

    BuiltinOutput {
        exit_code: if exit_status && !last_truthy { 1 } else { 0 },
        stdout: out,
        ..Default::default()
    }
}

fn eval_jq_pipeline(root: &Value, expr: &str) -> Result<Vec<Value>, String> {
    let mut current = vec![root.clone()];
    for stage in expr.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()) {
        let mut next = Vec::new();
        for val in current {
            let mut produced = eval_jq_stage(&val, stage)?;
            next.append(&mut produced);
        }
        current = next;
    }
    Ok(current)
}

fn eval_jq_stage(val: &Value, stage: &str) -> Result<Vec<Value>, String> {
    match stage {
        "." => return Ok(vec![val.clone()]),
        "keys" => {
            return match val {
                Value::Object(map) => {
                    let mut ks: Vec<Value> = map.keys().map(|k| Value::String(k.clone())).collect();
                    ks.sort_by(|a, b| a.as_str().cmp(&b.as_str()));
                    Ok(vec![Value::Array(ks)])
                }
                Value::Array(arr) => {
                    let ks = (0..arr.len()).map(Value::from).collect();
                    Ok(vec![Value::Array(ks)])
                }
                _ => Err("keys requires object or array".to_owned()),
            };
        }
        "length" => {
            let len = match val {
                Value::Array(a) => a.len(),
                Value::Object(m) => m.len(),
                Value::String(s) => s.chars().count(),
                Value::Null => 0,
                _ => return Err("length not supported for this JSON type".to_owned()),
            };
            return Ok(vec![Value::from(len)]);
        }
        "type" => {
            let t = match val {
                Value::Null => "null",
                Value::Bool(_) => "boolean",
                Value::Number(_) => "number",
                Value::String(_) => "string",
                Value::Array(_) => "array",
                Value::Object(_) => "object",
            };
            return Ok(vec![Value::String(t.to_owned())]);
        }
        _ => {}
    }

    // Path traversal like `.a.b[0].c[]`
    let mut cur = vec![val.clone()];
    let mut rest = stage.strip_prefix('.').unwrap_or(stage);
    while !rest.is_empty() {
        if rest.starts_with("[]") {
            let mut expanded = Vec::new();
            for item in cur {
                match item {
                    Value::Array(arr) => expanded.extend(arr),
                    Value::Object(map) => expanded.extend(map.into_values()),
                    _ => return Err("cannot iterate over scalar".to_owned()),
                }
            }
            cur = expanded;
            rest = &rest[2..];
            rest = rest.strip_prefix('.').unwrap_or(rest);
        } else if rest.starts_with('[') {
            let Some(close) = rest.find(']') else {
                return Err(format!("unterminated '[' in '{stage}'"));
            };
            let inside = rest[1..close].trim();
            let mut next = Vec::new();
            if let Ok(idx) = inside.parse::<isize>() {
                for item in cur {
                    if let Value::Array(arr) = item {
                        let actual = if idx < 0 {
                            arr.len().checked_sub(idx.unsigned_abs())
                        } else {
                            Some(idx as usize)
                        };
                        next.push(
                            actual
                                .and_then(|i| arr.get(i).cloned())
                                .unwrap_or(Value::Null),
                        );
                    } else {
                        next.push(Value::Null);
                    }
                }
            } else {
                let key = inside.trim_matches('"').trim_matches('\'');
                for item in cur {
                    next.push(item.get(key).cloned().unwrap_or(Value::Null));
                }
            }
            cur = next;
            rest = &rest[close + 1..];
            rest = rest.strip_prefix('.').unwrap_or(rest);
        } else {
            let end = rest.find(['.', '[']).unwrap_or(rest.len());
            let key = rest[..end].trim_matches('"');
            let mut next = Vec::new();
            for item in cur {
                next.push(item.get(key).cloned().unwrap_or(Value::Null));
            }
            cur = next;
            rest = &rest[end..];
            rest = rest.strip_prefix('.').unwrap_or(rest);
        }
    }

    Ok(cur)
}

/// Pure-Rust unified diff (`diff [-u] [-q] file1 file2`).
fn b_diff(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut brief = false;
    let mut files = Vec::new();
    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            if a.contains('q') {
                brief = true;
            }
        } else {
            files.push(ctx.resolve(a));
        }
    }
    if files.len() != 2 {
        return BuiltinOutput {
            exit_code: 2,
            stderr: "diff: usage: diff [-u] [-q] <file1> <file2>\n".to_owned(),
            ..Default::default()
        };
    }

    let read_lines = |p: &Path| -> Result<Vec<String>, String> {
        let raw = fs::read(to_extended_length_path(p))
            .map_err(|e| format!("diff: {}: {e}\n", p.display()))?;
        Ok(decode_windows_bytes(&raw)
            .replace("\r\n", "\n")
            .lines()
            .map(|l| l.to_owned())
            .collect())
    };

    let a_lines = match read_lines(&files[0]) {
        Ok(l) => l,
        Err(e) => {
            return BuiltinOutput {
                exit_code: 2,
                stderr: e,
                ..Default::default()
            };
        }
    };
    let b_lines = match read_lines(&files[1]) {
        Ok(l) => l,
        Err(e) => {
            return BuiltinOutput {
                exit_code: 2,
                stderr: e,
                ..Default::default()
            };
        }
    };

    if a_lines == b_lines {
        return BuiltinOutput::default();
    }
    if brief {
        return BuiltinOutput {
            exit_code: 1,
            stdout: format!(
                "Files {} and {} differ\n",
                files[0].display(),
                files[1].display()
            ),
            ..Default::default()
        };
    }

    // Simple LCS line diff for readable unified output
    let ops = compute_line_diff(&a_lines, &b_lines);
    let mut out = format!(
        "--- {}\n+++ {}\n@@ -1,{} +1,{} @@\n",
        files[0].display(),
        files[1].display(),
        a_lines.len(),
        b_lines.len()
    );
    for op in ops {
        match op {
            DiffOp::Eq(l) => out.push_str(&format!(" {l}\n")),
            DiffOp::Del(l) => out.push_str(&format!("-{l}\n")),
            DiffOp::Add(l) => out.push_str(&format!("+{l}\n")),
        }
    }

    BuiltinOutput {
        exit_code: 1,
        stdout: out,
        ..Default::default()
    }
}

enum DiffOp<'a> {
    Eq(&'a str),
    Del(&'a str),
    Add(&'a str),
}

fn compute_line_diff<'a>(a: &'a [String], b: &'a [String]) -> Vec<DiffOp<'a>> {
    // Cap DP table for huge files to keep memory bounded; fall back to block diff above 2000 lines.
    if a.len() * b.len() > 4_000_000 {
        let mut ops = Vec::with_capacity(a.len() + b.len());
        for l in a {
            ops.push(DiffOp::Del(l));
        }
        for l in b {
            ops.push(DiffOp::Add(l));
        }
        return ops;
    }

    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut ops = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if a[i] == b[j] {
            ops.push(DiffOp::Eq(&a[i]));
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            ops.push(DiffOp::Del(&a[i]));
            i += 1;
        } else {
            ops.push(DiffOp::Add(&b[j]));
            j += 1;
        }
    }
    while i < n {
        ops.push(DiffOp::Del(&a[i]));
        i += 1;
    }
    while j < m {
        ops.push(DiffOp::Add(&b[j]));
        j += 1;
    }
    ops
}

fn b_base64(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut decode = false;
    let mut file: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-d" || a == "--decode" {
            decode = true;
        } else if a == "-w" {
            i += 2;
            continue;
        } else if !a.starts_with('-') {
            file = Some(ctx.resolve(a));
        }
        i += 1;
    }

    let raw_bytes = match file {
        Some(p) => match fs::read(to_extended_length_path(&p)) {
            Ok(b) => b,
            Err(e) => {
                return BuiltinOutput {
                    exit_code: 1,
                    stderr: format!("base64: {}: {e}\n", p.display()),
                    ..Default::default()
                };
            }
        },
        None => ctx.stdin.as_bytes().to_vec(),
    };

    if decode {
        let cleaned: Vec<u8> = raw_bytes
            .into_iter()
            .filter(|b| !b.is_ascii_whitespace())
            .collect();
        match STANDARD.decode(cleaned) {
            Ok(decoded) => BuiltinOutput {
                stdout: decode_windows_bytes(&decoded),
                ..Default::default()
            },
            Err(e) => BuiltinOutput {
                exit_code: 1,
                stderr: format!("base64: invalid input: {e}\n"),
                ..Default::default()
            },
        }
    } else {
        let mut encoded = STANDARD.encode(raw_bytes);
        encoded.push('\n');
        BuiltinOutput {
            stdout: encoded,
            ..Default::default()
        }
    }
}

fn b_stat(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let targets: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(|a| ctx.resolve(a))
        .collect();
    if targets.is_empty() {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "stat: missing operand\n".to_owned(),
            ..Default::default()
        };
    }

    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    for t in targets {
        match fs::metadata(to_extended_length_path(&t)) {
            Ok(meta) => {
                let kind = if meta.is_dir() {
                    "directory"
                } else if meta.is_symlink() {
                    "symlink"
                } else {
                    "regular file"
                };
                let mtime = meta
                    .modified()
                    .ok()
                    .and_then(|m| m.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0);
                out.push_str(&format!(
                    "  File: {}\n  Size: {}  Type: {kind}  ModifiedEpoch: {mtime}\n",
                    t.display(),
                    meta.len()
                ));
            }
            Err(e) => {
                code = 1;
                err.push_str(&format!("stat: {}: {e}\n", t.display()));
            }
        }
    }

    BuiltinOutput {
        exit_code: code,
        stdout: out,
        stderr: err,
        ..Default::default()
    }
}

fn b_date(args: &[String]) -> BuiltinOutput {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    // Civil date conversion from Unix epoch seconds (Howard Hinnant algorithm, zero extra crates!)
    let (year, month, day, hour, min, sec) = epoch_to_utc(secs);
    let fmt = args
        .iter()
        .find_map(|a| a.strip_prefix('+'))
        .unwrap_or("%Y-%m-%dT%H:%M:%SZ");

    let rendered = fmt
        .replace("%Y", &format!("{year:04}"))
        .replace("%m", &format!("{month:02}"))
        .replace("%d", &format!("{day:02}"))
        .replace("%H", &format!("{hour:02}"))
        .replace("%M", &format!("{min:02}"))
        .replace("%S", &format!("{sec:02}"))
        .replace("%s", &secs.to_string());

    BuiltinOutput {
        stdout: format!("{rendered}\n"),
        ..Default::default()
    }
}

fn epoch_to_utc(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let sec = (secs % 60) as u32;
    let min = ((secs / 60) % 60) as u32;
    let hour = ((secs / 3600) % 24) as u32;
    let z = (secs / 86400) as i64 + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m as u32, d as u32, hour, min, sec)
}

fn b_mktemp(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    if ctx.read_only {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "mktemp: denied in read-only mode\n".to_owned(),
            ..Default::default()
        };
    }
    let is_dir = args.iter().any(|a| a == "-d");
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let base = std::env::temp_dir().join(format!("tmp.winbelt.{}.{nanos}", std::process::id()));
    let res = if is_dir {
        fs::create_dir_all(&base)
    } else {
        fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&base)
            .map(|_| ())
    };
    match res {
        Ok(()) => BuiltinOutput {
            stdout: format!("{}\n", base.display()),
            ..Default::default()
        },
        Err(e) => BuiltinOutput {
            exit_code: 1,
            stderr: format!("mktemp: {e}\n"),
            ..Default::default()
        },
    }
}
