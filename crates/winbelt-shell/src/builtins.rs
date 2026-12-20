use globset::Glob;
use ignore::WalkBuilder;
use regex::RegexBuilder;
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use walkdir::WalkDir;
use winbelt_core::encoding::decode_windows_bytes;
use winbelt_core::lock::{FileLockHolder, find_file_locks};
use winbelt_core::path::{
    is_within_dir, strip_verbatim_prefix, to_extended_length_path, translate_posix_path,
};
use winbelt_core::process::{kill_process_tree, list_ports};

#[derive(Debug, Default)]
pub struct BuiltinOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub lock_diagnostics: Vec<FileLockHolder>,
}

pub struct BuiltinContext<'a> {
    pub cwd: &'a mut PathBuf,
    pub env: &'a mut BTreeMap<String, String>,
    pub stdin: &'a str,
    pub write_root: Option<&'a Path>,
    pub read_only: bool,
}

impl<'a> BuiltinContext<'a> {
    pub(crate) fn resolve(&self, raw: &str) -> PathBuf {
        translate_posix_path(raw, self.cwd)
    }

    fn check_write(&self, target: &Path) -> Result<(), String> {
        if self.read_only {
            return Err(format!(
                "winbelt sandbox: write denied in read-only mode ({})",
                target.display()
            ));
        }
        if let Some(root) = self.write_root
            && !is_within_dir(target, root)
        {
            return Err(format!(
                "winbelt sandbox: write outside workspace root denied: {} (allowed root: {})",
                target.display(),
                root.display()
            ));
        }
        Ok(())
    }
}

/// Returns `true` if `cmd` is handled by WinBelt's native pure-Rust Unix/macOS builtins.
pub fn is_builtin(cmd: &str) -> bool {
    crate::builtins_extra::is_extra_builtin(cmd)
        || matches!(
            cmd,
            "echo"
                | "printf"
                | "pwd"
                | "cd"
                | "env"
                | "export"
                | "unset"
                | "true"
                | "false"
                | "sleep"
                | "ls"
                | "cat"
                | "head"
                | "tail"
                | "wc"
                | "grep"
                | "egrep"
                | "fgrep"
                | "find"
                | "sort"
                | "uniq"
                | "cut"
                | "tr"
                | "sed"
                | "tee"
                | "seq"
                | "rm"
                | "mkdir"
                | "touch"
                | "cp"
                | "mv"
                | "basename"
                | "dirname"
                | "realpath"
                | "which"
                | "lsof"
                | "kill"
                | "pbcopy"
                | "pbpaste"
                | "open"
        )
}

pub fn run_builtin(cmd: &str, args: &[String], ctx: &mut BuiltinContext<'_>) -> BuiltinOutput {
    if crate::builtins_extra::is_extra_builtin(cmd) {
        return crate::builtins_extra::run_extra_builtin(cmd, args, ctx);
    }
    match cmd {
        "echo" => b_echo(args),
        "printf" => b_printf(args),
        "pwd" => BuiltinOutput {
            stdout: format!("{}\n", strip_verbatim_prefix(ctx.cwd).display()),
            ..Default::default()
        },
        "cd" => b_cd(args, ctx),
        "env" => b_env(ctx),
        "export" => b_export(args, ctx),
        "unset" => b_unset(args, ctx),
        "true" => BuiltinOutput::default(),
        "false" => BuiltinOutput {
            exit_code: 1,
            ..Default::default()
        },
        "sleep" => b_sleep(args),
        "ls" => b_ls(args, ctx),
        "cat" => b_cat(args, ctx),
        "head" => b_head(args, ctx),
        "tail" => b_tail(args, ctx),
        "wc" => b_wc(args, ctx),
        "grep" => b_grep(args, ctx, false),
        "egrep" => b_grep(args, ctx, false),
        "fgrep" => b_grep(args, ctx, true),
        "find" => b_find(args, ctx),
        "sort" => b_sort(args, ctx),
        "uniq" => b_uniq(args, ctx),
        "cut" => b_cut(args, ctx),
        "tr" => b_tr(args, ctx),
        "sed" => b_sed(args, ctx),
        "tee" => b_tee(args, ctx),
        "seq" => b_seq(args),
        "rm" => b_rm(args, ctx),
        "mkdir" => b_mkdir(args, ctx),
        "touch" => b_touch(args, ctx),
        "cp" => b_cp(args, ctx),
        "mv" => b_mv(args, ctx),
        "basename" => b_basename(args),
        "dirname" => b_dirname(args),
        "realpath" => b_realpath(args, ctx),
        "which" => b_which(args, ctx),
        "lsof" => b_lsof(args, ctx),
        "kill" => b_kill(args),
        "pbcopy" => b_pbcopy(ctx),
        "pbpaste" => b_pbpaste(),
        "open" => b_open(args, ctx),
        _ => BuiltinOutput {
            exit_code: 127,
            stderr: format!("Unknown builtin: {cmd}\n"),
            ..Default::default()
        },
    }
}

fn b_echo(args: &[String]) -> BuiltinOutput {
    let mut no_newline = false;
    let mut interpret_escapes = false;
    let mut idx = 0;
    while idx < args.len() && args[idx].starts_with('-') && args[idx].len() > 1 {
        let flags = &args[idx][1..];
        if flags.chars().all(|c| matches!(c, 'n' | 'e' | 'E')) {
            if flags.contains('n') {
                no_newline = true;
            }
            if flags.contains('e') {
                interpret_escapes = true;
            }
            if flags.contains('E') {
                interpret_escapes = false;
            }
            idx += 1;
        } else {
            break;
        }
    }
    let joined = args[idx..].join(" ");
    let mut out = if interpret_escapes {
        unescape_c(&joined)
    } else {
        joined
    };
    if !no_newline {
        out.push('\n');
    }
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn b_printf(args: &[String]) -> BuiltinOutput {
    if args.is_empty() {
        return BuiltinOutput::default();
    }
    let fmt = unescape_c(&args[0]);
    let mut out = String::new();
    let mut arg_idx = 1;
    let chars: Vec<char> = fmt.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '%' && i + 1 < chars.len() {
            match chars[i + 1] {
                '%' => {
                    out.push('%');
                    i += 2;
                    continue;
                }
                's' | 'd' | 'i' | 'f' => {
                    if let Some(a) = args.get(arg_idx) {
                        out.push_str(a);
                        arg_idx += 1;
                    }
                    i += 2;
                    continue;
                }
                _ => {}
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn unescape_c(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('0') => out.push('\0'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn b_cd(args: &[String], ctx: &mut BuiltinContext<'_>) -> BuiltinOutput {
    let target = match args.first() {
        Some(arg) => ctx.resolve(arg),
        None => winbelt_core::path::home_dir().unwrap_or_else(|| ctx.cwd.clone()),
    };
    if target.is_dir() {
        *ctx.cwd = fs::canonicalize(&target)
            .map(|p| strip_verbatim_prefix(&p))
            .unwrap_or(target);
        BuiltinOutput::default()
    } else {
        BuiltinOutput {
            exit_code: 1,
            stderr: format!("cd: no such directory: {}\n", target.display()),
            ..Default::default()
        }
    }
}

fn b_env(ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut merged: BTreeMap<String, String> = std::env::vars().collect();
    for (k, v) in ctx.env.iter() {
        merged.insert(k.clone(), v.clone());
    }
    let mut out = String::new();
    for (k, v) in merged {
        out.push_str(&format!("{k}={v}\n"));
    }
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn b_export(args: &[String], ctx: &mut BuiltinContext<'_>) -> BuiltinOutput {
    if args.is_empty() {
        return b_env(ctx);
    }
    for arg in args {
        if let Some((k, v)) = arg.split_once('=') {
            ctx.env.insert(k.to_owned(), v.to_owned());
        }
    }
    BuiltinOutput::default()
}

fn b_unset(args: &[String], ctx: &mut BuiltinContext<'_>) -> BuiltinOutput {
    for arg in args {
        ctx.env.remove(arg);
    }
    BuiltinOutput::default()
}

fn b_sleep(args: &[String]) -> BuiltinOutput {
    let Some(raw) = args.first() else {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "sleep: missing operand\n".to_owned(),
            ..Default::default()
        };
    };
    let secs = if let Some(ms) = raw.strip_suffix("ms") {
        ms.parse::<f64>().map(|v| v / 1000.0)
    } else {
        raw.trim_end_matches('s').parse::<f64>()
    };
    match secs {
        Ok(s) if s >= 0.0 => {
            std::thread::sleep(Duration::from_secs_f64(s));
            BuiltinOutput::default()
        }
        _ => BuiltinOutput {
            exit_code: 1,
            stderr: format!("sleep: invalid duration '{raw}'\n"),
            ..Default::default()
        },
    }
}

fn b_ls(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut show_all = false;
    let mut long_fmt = false;
    let mut human = false;
    let mut paths = Vec::new();
    for arg in args {
        if arg.starts_with('-') && arg.len() > 1 {
            for c in arg[1..].chars() {
                match c {
                    'a' | 'A' => show_all = true,
                    'l' => long_fmt = true,
                    'h' => human = true,
                    '1' => {}
                    _ => {}
                }
            }
        } else {
            paths.push(ctx.resolve(arg));
        }
    }
    if paths.is_empty() {
        paths.push(ctx.cwd.clone());
    }

    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;

    for (idx, p) in paths.iter().enumerate() {
        if paths.len() > 1 {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str(&format!("{}:\n", p.display()));
        }
        if p.is_file() {
            let name = p
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| p.display().to_string());
            if long_fmt {
                let len = fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                out.push_str(&format!("- {:>8} {name}\n", format_size(len, human)));
            } else {
                out.push_str(&format!("{name}\n"));
            }
            continue;
        }
        match fs::read_dir(p) {
            Ok(rd) => {
                let mut items: Vec<(String, bool, u64)> = Vec::new();
                for entry in rd.flatten() {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if !show_all && name.starts_with('.') {
                        continue;
                    }
                    let meta = entry.metadata().ok();
                    let is_dir = meta.as_ref().map(|m| m.is_dir()).unwrap_or(false);
                    let len = meta.as_ref().map(|m| m.len()).unwrap_or(0);
                    items.push((name, is_dir, len));
                }
                items.sort_by_key(|a| a.0.to_lowercase());
                for (name, is_dir, len) in items {
                    if long_fmt {
                        let kind = if is_dir { "d" } else { "-" };
                        let suffix = if is_dir { "/" } else { "" };
                        out.push_str(&format!(
                            "{kind} {:>8} {name}{suffix}\n",
                            format_size(len, human)
                        ));
                    } else {
                        let suffix = if is_dir { "/" } else { "" };
                        out.push_str(&format!("{name}{suffix}\n"));
                    }
                }
            }
            Err(e) => {
                code = 1;
                err.push_str(&format!("ls: {}: {e}\n", p.display()));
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

fn format_size(bytes: u64, human: bool) -> String {
    if !human {
        return bytes.to_string();
    }
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut val = bytes as f64;
    let mut u = 0;
    while val >= 1024.0 && u + 1 < UNITS.len() {
        val /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes}B")
    } else {
        format!("{val:.1}{}", UNITS[u])
    }
}

fn read_text_file(path: &Path) -> Result<String, std::io::Error> {
    let ext = to_extended_length_path(path);
    let raw = fs::read(ext)?;
    Ok(decode_windows_bytes(&raw).replace("\r\n", "\n"))
}

fn b_cat(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut show_numbers = false;
    let mut files = Vec::new();
    for a in args {
        if a == "-n" {
            show_numbers = true;
        } else if a == "-" {
            files.push(None);
        } else if !a.starts_with('-') {
            files.push(Some(ctx.resolve(a)));
        }
    }
    if files.is_empty() {
        files.push(None);
    }

    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    let mut line_no = 1usize;

    for f in files {
        let content = match f {
            None => ctx.stdin.to_owned(),
            Some(p) => match read_text_file(&p) {
                Ok(c) => c,
                Err(e) => {
                    code = 1;
                    err.push_str(&format!("cat: {}: {e}\n", p.display()));
                    continue;
                }
            },
        };
        if show_numbers {
            for line in content.split_inclusive('\n') {
                out.push_str(&format!("{line_no:>6}\t{line}"));
                line_no += 1;
            }
        } else {
            out.push_str(&content);
        }
    }

    BuiltinOutput {
        exit_code: code,
        stdout: out,
        stderr: err,
        ..Default::default()
    }
}

fn parse_count_and_files(
    args: &[String],
    ctx: &BuiltinContext<'_>,
) -> (usize, Vec<Option<PathBuf>>) {
    let mut n: usize = 10;
    let mut files = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-n" {
            if let Some(next) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                n = next;
                i += 2;
                continue;
            }
        } else if let Some(rest) = a.strip_prefix("-n") {
            if let Ok(v) = rest.parse::<usize>() {
                n = v;
                i += 1;
                continue;
            }
        } else if a.starts_with('-') && a.len() > 1 && a[1..].chars().all(|c| c.is_ascii_digit()) {
            if let Ok(v) = a[1..].parse::<usize>() {
                n = v;
                i += 1;
                continue;
            }
        } else if a == "-" {
            files.push(None);
        } else if !a.starts_with('-') {
            files.push(Some(ctx.resolve(a)));
        }
        i += 1;
    }
    if files.is_empty() {
        files.push(None);
    }
    (n, files)
}

fn b_head(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let (n, files) = parse_count_and_files(args, ctx);
    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    for (idx, f) in files.iter().enumerate() {
        let content = match f {
            None => ctx.stdin.to_owned(),
            Some(p) => match read_text_file(p) {
                Ok(c) => {
                    if files.len() > 1 {
                        if idx > 0 {
                            out.push('\n');
                        }
                        out.push_str(&format!("==> {} <==\n", p.display()));
                    }
                    c
                }
                Err(e) => {
                    code = 1;
                    err.push_str(&format!("head: {}: {e}\n", p.display()));
                    continue;
                }
            },
        };
        for line in content.split_inclusive('\n').take(n) {
            out.push_str(line);
        }
    }
    BuiltinOutput {
        exit_code: code,
        stdout: out,
        stderr: err,
        ..Default::default()
    }
}

fn b_tail(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let (n, files) = parse_count_and_files(args, ctx);
    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    for (idx, f) in files.iter().enumerate() {
        let content = match f {
            None => ctx.stdin.to_owned(),
            Some(p) => match read_text_file(p) {
                Ok(c) => {
                    if files.len() > 1 {
                        if idx > 0 {
                            out.push('\n');
                        }
                        out.push_str(&format!("==> {} <==\n", p.display()));
                    }
                    c
                }
                Err(e) => {
                    code = 1;
                    err.push_str(&format!("tail: {}: {e}\n", p.display()));
                    continue;
                }
            },
        };
        let lines: Vec<&str> = content.split_inclusive('\n').collect();
        let start = lines.len().saturating_sub(n);
        for line in &lines[start..] {
            out.push_str(line);
        }
    }
    BuiltinOutput {
        exit_code: code,
        stdout: out,
        stderr: err,
        ..Default::default()
    }
}

fn b_wc(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut lines_flag = false;
    let mut words_flag = false;
    let mut bytes_flag = false;
    let mut files = Vec::new();
    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'l' => lines_flag = true,
                    'w' => words_flag = true,
                    'c' | 'm' => bytes_flag = true,
                    _ => {}
                }
            }
        } else {
            files.push(Some(ctx.resolve(a)));
        }
    }
    if !lines_flag && !words_flag && !bytes_flag {
        lines_flag = true;
        words_flag = true;
        bytes_flag = true;
    }
    if files.is_empty() {
        files.push(None);
    }

    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    for f in files {
        let (label, content) = match f {
            None => (None, ctx.stdin.to_owned()),
            Some(p) => match read_text_file(&p) {
                Ok(c) => (Some(p.display().to_string()), c),
                Err(e) => {
                    code = 1;
                    err.push_str(&format!("wc: {}: {e}\n", p.display()));
                    continue;
                }
            },
        };
        let l = content.lines().count();
        let w = content.split_whitespace().count();
        let b = content.len();
        let mut parts = Vec::new();
        if lines_flag {
            parts.push(l.to_string());
        }
        if words_flag {
            parts.push(w.to_string());
        }
        if bytes_flag {
            parts.push(b.to_string());
        }
        if let Some(name) = label {
            out.push_str(&format!("{} {name}\n", parts.join(" ")));
        } else {
            out.push_str(&format!("{}\n", parts.join(" ")));
        }
    }

    BuiltinOutput {
        exit_code: code,
        stdout: out,
        stderr: err,
        ..Default::default()
    }
}

pub(crate) struct Grep {
    pub regex: regex::Regex,
    pub invert: bool,
    pub line_numbers: bool,
    pub count_only: bool,
    pub recursive: bool,
    pub targets: Vec<PathBuf>,
    files_only: bool,
}

pub(crate) fn parse_grep(
    args: &[String],
    cwd: &Path,
    default_fixed: bool,
) -> Result<Grep, BuiltinOutput> {
    let mut ignore_case = false;
    let mut line_numbers = false;
    let mut recursive = false;
    let mut files_only = false;
    let mut count_only = false;
    let mut invert = false;
    let mut fixed = default_fixed;
    let mut word_regex = false;
    let mut pattern: Option<String> = None;
    let mut targets = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-e" {
            if let Some(pat) = args.get(i + 1) {
                pattern = Some(pat.clone());
                i += 2;
                continue;
            }
        } else if a.starts_with('-') && a.len() > 1 && pattern.is_none() {
            for c in a[1..].chars() {
                match c {
                    'i' => ignore_case = true,
                    'n' => line_numbers = true,
                    'r' | 'R' => recursive = true,
                    'l' => files_only = true,
                    'c' => count_only = true,
                    'v' => invert = true,
                    'F' => fixed = true,
                    'E' => fixed = false,
                    'w' => word_regex = true,
                    _ => {}
                }
            }
        } else if pattern.is_none() {
            pattern = Some(a.clone());
        } else {
            targets.push(translate_posix_path(a, cwd));
        }
        i += 1;
    }

    let Some(raw_pat) = pattern else {
        return Err(BuiltinOutput {
            exit_code: 2,
            stderr: "grep: missing search pattern\n".to_owned(),
            ..Default::default()
        });
    };

    let pat_str = if fixed {
        regex::escape(&raw_pat)
    } else {
        raw_pat
    };
    let final_pat = if word_regex {
        format!(r"\b(?:{pat_str})\b")
    } else {
        pat_str
    };

    let regex = match RegexBuilder::new(&final_pat)
        .case_insensitive(ignore_case)
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            return Err(BuiltinOutput {
                exit_code: 2,
                stderr: format!("grep: invalid regex: {e}\n"),
                ..Default::default()
            });
        }
    };

    Ok(Grep {
        regex,
        invert,
        line_numbers,
        count_only,
        recursive,
        targets,
        files_only,
    })
}

fn b_grep(args: &[String], ctx: &BuiltinContext<'_>, default_fixed: bool) -> BuiltinOutput {
    let Grep {
        regex,
        invert,
        line_numbers,
        count_only,
        recursive,
        mut targets,
        files_only,
    } = match parse_grep(args, ctx.cwd, default_fixed) {
        Ok(config) => config,
        Err(e) => return e,
    };
    let mut out = String::new();
    let mut err = String::new();
    let mut total_matches = 0usize;

    if targets.is_empty() && !recursive {
        for (idx, line) in ctx.stdin.lines().enumerate() {
            let matched = regex.is_match(line) ^ invert;
            if matched {
                total_matches += 1;
                if !count_only {
                    if line_numbers {
                        out.push_str(&format!("{}:{line}\n", idx + 1));
                    } else {
                        out.push_str(&format!("{line}\n"));
                    }
                }
            }
        }
        if count_only {
            out.push_str(&format!("{total_matches}\n"));
        }
        return BuiltinOutput {
            exit_code: if total_matches > 0 { 0 } else { 1 },
            stdout: out,
            ..Default::default()
        };
    }

    if targets.is_empty() && recursive {
        targets.push(ctx.cwd.clone());
    }

    let mut files = Vec::new();
    for t in targets {
        if t.is_file() {
            files.push(t);
        } else if t.is_dir() {
            if recursive {
                let walker = WalkBuilder::new(&t).hidden(false).build();
                for entry in walker.flatten() {
                    if entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                        files.push(entry.into_path());
                    }
                }
            } else {
                err.push_str(&format!("grep: {}: is a directory\n", t.display()));
            }
        } else {
            err.push_str(&format!(
                "grep: {}: no such file or directory\n",
                t.display()
            ));
        }
    }

    let show_filename = files.len() > 1 || recursive;
    for file in files {
        let Ok(raw) = fs::read(to_extended_length_path(&file)) else {
            continue;
        };
        // Skip likely binary files cleanly
        if raw.iter().take(4096).any(|&b| b == 0) {
            continue;
        }
        let text = decode_windows_bytes(&raw).replace("\r\n", "\n");
        let rel = file
            .strip_prefix(&*ctx.cwd)
            .unwrap_or(&file)
            .display()
            .to_string()
            .replace('\\', "/");

        let mut file_matches = 0usize;
        for (idx, line) in text.lines().enumerate() {
            let matched = regex.is_match(line) ^ invert;
            if matched {
                file_matches += 1;
                total_matches += 1;
                if files_only {
                    out.push_str(&format!("{rel}\n"));
                    break;
                }
                if !count_only {
                    match (show_filename, line_numbers) {
                        (true, true) => out.push_str(&format!("{rel}:{}:{line}\n", idx + 1)),
                        (true, false) => out.push_str(&format!("{rel}:{line}\n")),
                        (false, true) => out.push_str(&format!("{}:{line}\n", idx + 1)),
                        (false, false) => out.push_str(&format!("{line}\n")),
                    }
                }
            }
        }
        if count_only && (file_matches > 0 || !show_filename) {
            if show_filename {
                out.push_str(&format!("{rel}:{file_matches}\n"));
            } else {
                out.push_str(&format!("{file_matches}\n"));
            }
        }
    }

    BuiltinOutput {
        exit_code: if total_matches > 0 { 0 } else { 1 },
        stdout: out,
        stderr: err,
        ..Default::default()
    }
}

fn b_find(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut root = ctx.cwd.clone();
    let mut name_glob: Option<(String, bool)> = None;
    let mut kind_filter: Option<char> = None;
    let mut max_depth: Option<usize> = None;

    let mut i = 0;
    if let Some(first) = args.first()
        && !first.starts_with('-')
    {
        root = ctx.resolve(first);
        i = 1;
    }
    while i < args.len() {
        match args[i].as_str() {
            "-name" => {
                if let Some(p) = args.get(i + 1) {
                    name_glob = Some((p.clone(), false));
                    i += 2;
                    continue;
                }
            }
            "-iname" => {
                if let Some(p) = args.get(i + 1) {
                    name_glob = Some((p.to_lowercase(), true));
                    i += 2;
                    continue;
                }
            }
            "-type" => {
                if let Some(t) = args.get(i + 1).and_then(|s| s.chars().next()) {
                    kind_filter = Some(t);
                    i += 2;
                    continue;
                }
            }
            "-maxdepth" => {
                if let Some(d) = args.get(i + 1).and_then(|s| s.parse::<usize>().ok()) {
                    max_depth = Some(d);
                    i += 2;
                    continue;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let matcher = name_glob
        .as_ref()
        .and_then(|(pat, _)| Glob::new(pat).ok().map(|g| g.compile_matcher()));
    let case_insensitive = name_glob.as_ref().map(|(_, ci)| *ci).unwrap_or(false);

    let mut walker = WalkDir::new(&root);
    if let Some(d) = max_depth {
        walker = walker.max_depth(d);
    }

    let mut out = String::new();
    for entry in walker.into_iter().flatten() {
        let ft = entry.file_type();
        if let Some(k) = kind_filter {
            if k == 'f' && !ft.is_file() {
                continue;
            }
            if k == 'd' && !ft.is_dir() {
                continue;
            }
        }
        if let Some(ref m) = matcher {
            let fname = entry.file_name().to_string_lossy();
            let check = if case_insensitive {
                fname.to_lowercase()
            } else {
                fname.into_owned()
            };
            if !m.is_match(check) {
                continue;
            }
        }
        let disp = entry
            .path()
            .strip_prefix(&*ctx.cwd)
            .unwrap_or(entry.path())
            .display()
            .to_string()
            .replace('\\', "/");
        if disp.is_empty() {
            out.push_str(".\n");
        } else {
            out.push_str(&format!("{disp}\n"));
        }
    }

    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn b_sort(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut reverse = false;
    let mut unique = false;
    let mut numeric = false;
    let mut file: Option<PathBuf> = None;
    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'r' => reverse = true,
                    'u' => unique = true,
                    'n' => numeric = true,
                    _ => {}
                }
            }
        } else {
            file = Some(ctx.resolve(a));
        }
    }
    let content = match file {
        Some(p) => match read_text_file(&p) {
            Ok(c) => c,
            Err(e) => {
                return BuiltinOutput {
                    exit_code: 1,
                    stderr: format!("sort: {}: {e}\n", p.display()),
                    ..Default::default()
                };
            }
        },
        None => ctx.stdin.to_owned(),
    };
    let mut lines: Vec<String> = content.lines().map(|l| l.to_owned()).collect();
    if numeric {
        lines.sort_by(|a, b| {
            let na = leading_number(a);
            let nb = leading_number(b);
            na.partial_cmp(&nb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.cmp(b))
        });
    } else {
        lines.sort();
    }
    if reverse {
        lines.reverse();
    }
    if unique {
        lines.dedup();
    }
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn leading_number(s: &str) -> f64 {
    let trimmed = s.trim_start();
    let end = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.' && c != '-')
        .unwrap_or(trimmed.len());
    trimmed[..end].parse::<f64>().unwrap_or(0.0)
}

fn b_uniq(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut count = false;
    let mut ignore_case = false;
    for a in args {
        if a == "-c" {
            count = true;
        } else if a == "-i" {
            ignore_case = true;
        }
    }
    let mut out = String::new();
    let mut prev: Option<String> = None;
    let mut run = 0usize;

    let flush = |out: &mut String, prev: &Option<String>, run: usize| {
        if let Some(line) = prev {
            if count {
                out.push_str(&format!("{run:>7} {line}\n"));
            } else {
                out.push_str(&format!("{line}\n"));
            }
        }
    };

    for line in ctx.stdin.lines() {
        let same = match &prev {
            Some(p) if ignore_case => p.eq_ignore_ascii_case(line),
            Some(p) => p == line,
            None => false,
        };
        if same {
            run += 1;
        } else {
            flush(&mut out, &prev, run);
            prev = Some(line.to_owned());
            run = 1;
        }
    }
    flush(&mut out, &prev, run);
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn b_cut(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut delim = '\t';
    let mut fields: Vec<usize> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-d" {
            if let Some(d) = args.get(i + 1).and_then(|s| s.chars().next()) {
                delim = d;
                i += 2;
                continue;
            }
        } else if let Some(rest) = a.strip_prefix("-d") {
            if let Some(d) = rest.chars().next() {
                delim = d;
            }
        } else if a == "-f" {
            if let Some(spec) = args.get(i + 1) {
                fields = parse_field_list(spec);
                i += 2;
                continue;
            }
        } else if let Some(rest) = a.strip_prefix("-f") {
            fields = parse_field_list(rest);
        }
        i += 1;
    }

    let mut out = String::new();
    for line in ctx.stdin.lines() {
        let parts: Vec<&str> = line.split(delim).collect();
        let selected: Vec<&str> = fields
            .iter()
            .filter_map(|&idx| idx.checked_sub(1).and_then(|j| parts.get(j)).copied())
            .collect();
        out.push_str(&selected.join(&delim.to_string()));
        out.push('\n');
    }
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn parse_field_list(spec: &str) -> Vec<usize> {
    let mut out = Vec::new();
    for part in spec.split(',') {
        if let Some((a, b)) = part.split_once('-') {
            if let (Ok(start), Ok(end)) = (a.parse::<usize>(), b.parse::<usize>()) {
                for n in start..=end {
                    out.push(n);
                }
            }
        } else if let Ok(n) = part.parse::<usize>() {
            out.push(n);
        }
    }
    out
}

pub(crate) fn expand_tr_set(raw: &str) -> Vec<char> {
    let chars: Vec<char> = unescape_c(raw).chars().collect();
    let mut out = Vec::with_capacity(chars.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 2 < chars.len() && chars[i + 1] == '-' && chars[i] <= chars[i + 2] {
            for c in chars[i]..=chars[i + 2] {
                out.push(c);
            }
            i += 3;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn b_tr(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let delete_mode = args.first().map(|s| s == "-d").unwrap_or(false);
    let offset = if delete_mode { 1 } else { 0 };
    let Some(set1) = args.get(offset) else {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "tr: missing operand\n".to_owned(),
            ..Default::default()
        };
    };
    let s1 = expand_tr_set(set1);
    if delete_mode {
        let out: String = ctx.stdin.chars().filter(|c| !s1.contains(c)).collect();
        return BuiltinOutput {
            stdout: out,
            ..Default::default()
        };
    }
    let Some(set2) = args.get(offset + 1) else {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "tr: missing second set\n".to_owned(),
            ..Default::default()
        };
    };
    let s2 = expand_tr_set(set2);
    let out: String = ctx
        .stdin
        .chars()
        .map(|c| {
            if let Some(pos) = s1.iter().position(|&x| x == c) {
                *s2.get(pos).or_else(|| s2.last()).unwrap_or(&c)
            } else {
                c
            }
        })
        .collect();
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn b_sed(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut quiet = false;
    let mut expr: Option<String> = None;
    let mut file: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-n" {
            quiet = true;
        } else if a == "-e" {
            if let Some(e) = args.get(i + 1) {
                expr = Some(e.clone());
                i += 2;
                continue;
            }
        } else if expr.is_none() && !a.starts_with('-') {
            expr = Some(a.clone());
        } else if !a.starts_with('-') {
            file = Some(ctx.resolve(a));
        }
        i += 1;
    }

    let Some(script) = expr else {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "sed: missing expression\n".to_owned(),
            ..Default::default()
        };
    };
    let content = match file {
        Some(p) => match read_text_file(&p) {
            Ok(c) => c,
            Err(e) => {
                return BuiltinOutput {
                    exit_code: 1,
                    stderr: format!("sed: {}: {e}\n", p.display()),
                    ..Default::default()
                };
            }
        },
        None => ctx.stdin.to_owned(),
    };

    // Support `s/pat/rep/[g][i]`
    if let Some(rest) = script.strip_prefix('s')
        && let Some(delim) = rest.chars().next()
    {
        let parts: Vec<&str> = rest[delim.len_utf8()..].split(delim).collect();
        if parts.len() >= 2 {
            let pat = parts[0];
            let rep = parts[1];
            let flags = parts.get(2).copied().unwrap_or("");
            let global = flags.contains('g');
            let ci = flags.contains('i');
            let re = match RegexBuilder::new(pat).case_insensitive(ci).build() {
                Ok(r) => r,
                Err(e) => {
                    return BuiltinOutput {
                        exit_code: 1,
                        stderr: format!("sed: invalid pattern: {e}\n"),
                        ..Default::default()
                    };
                }
            };
            let mut out = String::new();
            for line in content.lines() {
                let replaced = if global {
                    re.replace_all(line, rep)
                } else {
                    re.replace(line, rep)
                };
                out.push_str(&replaced);
                out.push('\n');
            }
            return BuiltinOutput {
                stdout: out,
                ..Default::default()
            };
        }
    }

    // Support `-n '1,10p'` or `'5p'` line-range printing
    if let Some(range_str) = script.strip_suffix('p') {
        let (start, end) = if let Some((a, b)) = range_str.split_once(',') {
            (
                a.parse::<usize>().unwrap_or(1),
                b.parse::<usize>().unwrap_or(usize::MAX),
            )
        } else {
            let n = range_str.parse::<usize>().unwrap_or(1);
            (n, n)
        };
        let mut out = String::new();
        for (idx, line) in content.lines().enumerate() {
            let ln = idx + 1;
            if (ln >= start && ln <= end) || !quiet {
                out.push_str(line);
                out.push('\n');
            }
        }
        return BuiltinOutput {
            stdout: out,
            ..Default::default()
        };
    }

    BuiltinOutput {
        exit_code: 1,
        stderr: format!("sed: unsupported expression '{script}'\n"),
        ..Default::default()
    }
}

fn b_tee(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut append = false;
    let mut targets = Vec::new();
    for a in args {
        if a == "-a" {
            append = true;
        } else if !a.starts_with('-') {
            targets.push(ctx.resolve(a));
        }
    }
    let mut err = String::new();
    let mut code = 0;
    for t in targets {
        if let Err(msg) = ctx.check_write(&t) {
            code = 1;
            err.push_str(&format!("{msg}\n"));
            continue;
        }
        let open_res = OpenOptions::new()
            .create(true)
            .write(true)
            .append(append)
            .truncate(!append)
            .open(to_extended_length_path(&t));
        match open_res {
            Ok(mut f) => {
                if let Err(e) = f.write_all(ctx.stdin.as_bytes()) {
                    code = 1;
                    err.push_str(&format!("tee: {}: {e}\n", t.display()));
                }
            }
            Err(e) => {
                code = 1;
                err.push_str(&format!("tee: {}: {e}\n", t.display()));
            }
        }
    }
    BuiltinOutput {
        exit_code: code,
        stdout: ctx.stdin.to_owned(),
        stderr: err,
        ..Default::default()
    }
}

fn b_seq(args: &[String]) -> BuiltinOutput {
    let nums: Vec<i64> = args.iter().filter_map(|s| s.parse::<i64>().ok()).collect();
    let (start, step, end) = match nums.as_slice() {
        [end] => (1, 1, *end),
        [start, end] => (*start, 1, *end),
        [start, step, end] => (*start, *step, *end),
        _ => {
            return BuiltinOutput {
                exit_code: 1,
                stderr: "seq: usage: seq [FIRST [INCREMENT]] LAST\n".to_owned(),
                ..Default::default()
            };
        }
    };
    if step == 0 {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "seq: zero increment\n".to_owned(),
            ..Default::default()
        };
    }
    let mut out = String::new();
    let mut cur = start;
    while (step > 0 && cur <= end) || (step < 0 && cur >= end) {
        out.push_str(&format!("{cur}\n"));
        cur += step;
    }
    BuiltinOutput {
        stdout: out,
        ..Default::default()
    }
}

fn b_rm(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut recursive = false;
    let mut force = false;
    let mut targets = Vec::new();
    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            for c in a[1..].chars() {
                match c {
                    'r' | 'R' => recursive = true,
                    'f' => force = true,
                    _ => {}
                }
            }
        } else {
            targets.push(ctx.resolve(a));
        }
    }
    if targets.is_empty() && !force {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "rm: missing operand\n".to_owned(),
            ..Default::default()
        };
    }

    let mut err = String::new();
    let mut code = 0;
    let mut locks = Vec::new();

    for t in targets {
        if let Err(msg) = ctx.check_write(&t) {
            code = 1;
            err.push_str(&format!("{msg}\n"));
            continue;
        }
        if !t.exists() {
            if !force {
                code = 1;
                err.push_str(&format!(
                    "rm: cannot remove '{}': No such file or directory\n",
                    t.display()
                ));
            }
            continue;
        }
        let ext = to_extended_length_path(&t);
        let res = if t.is_dir() {
            if recursive {
                fs::remove_dir_all(&ext)
            } else {
                Err(std::io::Error::other("is a directory (use -r)"))
            }
        } else {
            fs::remove_file(&ext)
        };
        if let Err(e) = res {
            code = 1;
            err.push_str(&format!("rm: cannot remove '{}': {e}\n", t.display()));
            // Automatically run Win32 Restart Manager lock diagnosis!
            if let Ok(found) = find_file_locks(&t, 128)
                && !found.is_empty()
            {
                err.push_str("  [WinBelt Lock Doctor] Locked by:\n");
                for holder in &found {
                    err.push_str(&format!(
                        "    - PID {} ({}) {}\n",
                        holder.pid,
                        holder.name,
                        holder.executable.as_deref().unwrap_or("")
                    ));
                }
                err.push_str(&format!(
                    "  Hint: run `winbelt lock \"{}\" --kill` to release the lock.\n",
                    t.display()
                ));
                locks.extend(found);
            }
        }
    }

    BuiltinOutput {
        exit_code: code,
        stderr: err,
        lock_diagnostics: locks,
        ..Default::default()
    }
}

fn b_mkdir(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut parents = false;
    let mut dirs = Vec::new();
    for a in args {
        if a == "-p" {
            parents = true;
        } else if !a.starts_with('-') {
            dirs.push(ctx.resolve(a));
        }
    }
    let mut err = String::new();
    let mut code = 0;
    for d in dirs {
        if let Err(msg) = ctx.check_write(&d) {
            code = 1;
            err.push_str(&format!("{msg}\n"));
            continue;
        }
        let ext = to_extended_length_path(&d);
        let res = if parents {
            fs::create_dir_all(ext)
        } else {
            fs::create_dir(ext)
        };
        if let Err(e) = res {
            code = 1;
            err.push_str(&format!("mkdir: {}: {e}\n", d.display()));
        }
    }
    BuiltinOutput {
        exit_code: code,
        stderr: err,
        ..Default::default()
    }
}

fn b_touch(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut err = String::new();
    let mut code = 0;
    for a in args {
        if a.starts_with('-') {
            continue;
        }
        let p = ctx.resolve(a);
        if let Err(msg) = ctx.check_write(&p) {
            code = 1;
            err.push_str(&format!("{msg}\n"));
            continue;
        }
        if let Err(e) = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(to_extended_length_path(&p))
        {
            code = 1;
            err.push_str(&format!("touch: {}: {e}\n", p.display()));
        }
    }
    BuiltinOutput {
        exit_code: code,
        stderr: err,
        ..Default::default()
    }
}

fn b_cp(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut recursive = false;
    let mut paths = Vec::new();
    for a in args {
        if a.starts_with('-') && a.len() > 1 {
            if a.contains('r') || a.contains('R') {
                recursive = true;
            }
        } else {
            paths.push(ctx.resolve(a));
        }
    }
    if paths.len() < 2 {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "cp: missing destination operand\n".to_owned(),
            ..Default::default()
        };
    }
    let dst = paths.pop().unwrap();
    if let Err(msg) = ctx.check_write(&dst) {
        return BuiltinOutput {
            exit_code: 1,
            stderr: format!("{msg}\n"),
            ..Default::default()
        };
    }

    let mut err = String::new();
    let mut code = 0;
    for src in paths {
        let final_dst = if dst.is_dir() {
            if let Some(name) = src.file_name() {
                dst.join(name)
            } else {
                dst.clone()
            }
        } else {
            dst.clone()
        };
        if src.is_dir() {
            if !recursive {
                code = 1;
                err.push_str(&format!(
                    "cp: -r not specified; omitting directory '{}'\n",
                    src.display()
                ));
                continue;
            }
            if let Err(e) = copy_dir_recursive(&src, &final_dst) {
                code = 1;
                err.push_str(&format!("cp: {}: {e}\n", src.display()));
            }
        } else if let Err(e) = fs::copy(
            to_extended_length_path(&src),
            to_extended_length_path(&final_dst),
        ) {
            code = 1;
            err.push_str(&format!("cp: {}: {e}\n", src.display()));
        }
    }
    BuiltinOutput {
        exit_code: code,
        stderr: err,
        ..Default::default()
    }
}

fn copy_dir_recursive(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(to_extended_length_path(dst))?;
    for entry in fs::read_dir(to_extended_length_path(src))? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_dir_recursive(&entry.path(), &target)?;
        } else {
            fs::copy(
                to_extended_length_path(&entry.path()),
                to_extended_length_path(&target),
            )?;
        }
    }
    Ok(())
}

fn b_mv(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut paths: Vec<PathBuf> = args
        .iter()
        .filter(|a| !a.starts_with('-'))
        .map(|a| ctx.resolve(a))
        .collect();
    if paths.len() < 2 {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "mv: missing destination operand\n".to_owned(),
            ..Default::default()
        };
    }
    let dst = paths.pop().unwrap();
    if let Err(msg) = ctx.check_write(&dst) {
        return BuiltinOutput {
            exit_code: 1,
            stderr: format!("{msg}\n"),
            ..Default::default()
        };
    }
    let mut err = String::new();
    let mut code = 0;
    for src in paths {
        if let Err(msg) = ctx.check_write(&src) {
            code = 1;
            err.push_str(&format!("{msg}\n"));
            continue;
        }
        let target = if dst.is_dir() {
            src.file_name()
                .map(|n| dst.join(n))
                .unwrap_or_else(|| dst.clone())
        } else {
            dst.clone()
        };
        if let Err(e) = fs::rename(
            to_extended_length_path(&src),
            to_extended_length_path(&target),
        ) {
            code = 1;
            err.push_str(&format!("mv: {}: {e}\n", src.display()));
        }
    }
    BuiltinOutput {
        exit_code: code,
        stderr: err,
        ..Default::default()
    }
}

fn b_basename(args: &[String]) -> BuiltinOutput {
    let Some(raw) = args.first() else {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "basename: missing operand\n".to_owned(),
            ..Default::default()
        };
    };
    let name = Path::new(raw)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| raw.clone());
    let trimmed = if let Some(suffix) = args.get(1) {
        name.strip_suffix(suffix).unwrap_or(&name).to_owned()
    } else {
        name
    };
    BuiltinOutput {
        stdout: format!("{trimmed}\n"),
        ..Default::default()
    }
}

fn b_dirname(args: &[String]) -> BuiltinOutput {
    let Some(raw) = args.first() else {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "dirname: missing operand\n".to_owned(),
            ..Default::default()
        };
    };
    let parent = Path::new(raw)
        .parent()
        .map(|p| {
            let s = p.to_string_lossy();
            if s.is_empty() {
                ".".to_owned()
            } else {
                s.into_owned()
            }
        })
        .unwrap_or_else(|| ".".to_owned());
    BuiltinOutput {
        stdout: format!("{parent}\n"),
        ..Default::default()
    }
}

fn b_realpath(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    for a in args {
        if a.starts_with('-') {
            continue;
        }
        let p = ctx.resolve(a);
        match fs::canonicalize(&p) {
            Ok(c) => out.push_str(&format!("{}\n", strip_verbatim_prefix(&c).display())),
            Err(e) => {
                code = 1;
                err.push_str(&format!("realpath: {}: {e}\n", p.display()));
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

fn b_which(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let mut out = String::new();
    let mut code = 0;
    for name in args {
        if is_builtin(name) {
            out.push_str(&format!("{name}: winbelt built-in command\n"));
            continue;
        }
        if let Some(found) = resolve_executable(name, ctx.env) {
            out.push_str(&format!("{}\n", found.display()));
        } else {
            code = 1;
        }
    }
    BuiltinOutput {
        exit_code: code,
        stdout: out,
        ..Default::default()
    }
}

/// Resolve an external command across `PATH` and `PATHEXT` (`.exe`, `.cmd`, `.bat`, `.com`).
pub fn resolve_executable(name: &str, env: &BTreeMap<String, String>) -> Option<PathBuf> {
    let candidate = Path::new(name);
    if candidate.components().count() > 1 || candidate.is_absolute() {
        if candidate.is_file() {
            return Some(candidate.to_path_buf());
        }
        for ext in [".exe", ".cmd", ".bat", ".com"] {
            let with_ext = PathBuf::from(format!("{name}{ext}"));
            if with_ext.is_file() {
                return Some(with_ext);
            }
        }
        return None;
    }

    let path_var = env
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("PATH"))
        .map(|(_, v)| v.clone())
        .or_else(|| std::env::var("PATH").ok())
        .unwrap_or_default();

    let pathext_var = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
    let exts: Vec<String> = pathext_var
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();

    let has_ext = candidate.extension().is_some();
    for dir in std::env::split_paths(&path_var) {
        if has_ext {
            let full = dir.join(name);
            if full.is_file() {
                return Some(full);
            }
        } else {
            for ext in &exts {
                let full = dir.join(format!("{name}{ext}"));
                if full.is_file() {
                    return Some(full);
                }
            }
            let raw = dir.join(name);
            if raw.is_file() {
                return Some(raw);
            }
        }
    }
    None
}

fn b_lsof(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    // Support `lsof -i :3000`, `lsof -i:3000`, `lsof -i`, or `lsof <file_path>`
    let mut port_mode = false;
    let mut filter_port: Option<u16> = None;
    let mut target_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-i" {
            port_mode = true;
            if let Some(next) = args.get(i + 1)
                && let Some(p) = parse_port_spec(next)
            {
                filter_port = Some(p);
                i += 2;
                continue;
            }
        } else if let Some(rest) = a.strip_prefix("-i") {
            port_mode = true;
            filter_port = parse_port_spec(rest);
        } else if !a.starts_with('-') {
            target_path = Some(ctx.resolve(a));
        }
        i += 1;
    }

    if port_mode || target_path.is_none() {
        match list_ports(filter_port, false) {
            Ok(entries) => {
                let mut out =
                    String::from("PROTO  LOCAL                    STATE        PID    COMMAND\n");
                for e in &entries {
                    let local = format!("{}:{}", e.local_addr, e.local_port);
                    out.push_str(&format!(
                        "{:<6} {:<24} {:<12} {:<6} {}\n",
                        e.protocol, local, e.state, e.pid, e.process_name
                    ));
                }
                BuiltinOutput {
                    exit_code: if entries.is_empty() && filter_port.is_some() {
                        1
                    } else {
                        0
                    },
                    stdout: out,
                    ..Default::default()
                }
            }
            Err(e) => BuiltinOutput {
                exit_code: 1,
                stderr: format!("lsof: {e}\n"),
                ..Default::default()
            },
        }
    } else if let Some(p) = target_path {
        match find_file_locks(&p, 128) {
            Ok(holders) => {
                let mut out = String::new();
                for h in &holders {
                    out.push_str(&format!(
                        "{:<8} {:<24} {}\n",
                        h.pid,
                        h.name,
                        h.executable.as_deref().unwrap_or("")
                    ));
                }
                BuiltinOutput {
                    exit_code: if holders.is_empty() { 1 } else { 0 },
                    stdout: out,
                    lock_diagnostics: holders,
                    ..Default::default()
                }
            }
            Err(e) => BuiltinOutput {
                exit_code: 1,
                stderr: format!("lsof: {e}\n"),
                ..Default::default()
            },
        }
    } else {
        BuiltinOutput::default()
    }
}

fn parse_port_spec(spec: &str) -> Option<u16> {
    let s = spec.trim();
    let digits = s.rsplit_once(':').map(|(_, p)| p).unwrap_or(s);
    digits.parse::<u16>().ok()
}

fn b_kill(args: &[String]) -> BuiltinOutput {
    let mut pids = Vec::new();
    for a in args {
        if a.starts_with('-') {
            continue;
        }
        if let Ok(pid) = a.parse::<u32>() {
            pids.push(pid);
        }
    }
    if pids.is_empty() {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "kill: usage: kill [-9] <pid>...\n".to_owned(),
            ..Default::default()
        };
    }
    let mut out = String::new();
    let mut err = String::new();
    let mut code = 0;
    for pid in pids {
        match kill_process_tree(pid) {
            Ok(killed) => out.push_str(&format!("terminated process tree: {killed:?}\n")),
            Err(e) => {
                code = 1;
                err.push_str(&format!("kill: {e}\n"));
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

fn b_pbcopy(ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    match set_clipboard_text_raw(ctx.stdin) {
        Ok(()) => BuiltinOutput::default(),
        Err(e) => BuiltinOutput {
            exit_code: 1,
            stderr: format!("pbcopy: {e}\n"),
            ..Default::default()
        },
    }
}

fn b_pbpaste() -> BuiltinOutput {
    match get_clipboard_text_raw() {
        Ok(text) => BuiltinOutput {
            stdout: text,
            ..Default::default()
        },
        Err(e) => BuiltinOutput {
            exit_code: 1,
            stderr: format!("pbpaste: {e}\n"),
            ..Default::default()
        },
    }
}

fn b_open(args: &[String], ctx: &BuiltinContext<'_>) -> BuiltinOutput {
    let Some(target) = args.first() else {
        return BuiltinOutput {
            exit_code: 1,
            stderr: "open: missing file or URL\n".to_owned(),
            ..Default::default()
        };
    };
    let resolved = if target.starts_with("http://") || target.starts_with("https://") {
        target.clone()
    } else {
        ctx.resolve(target).display().to_string()
    };
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;

    let verb: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
    let file: Vec<u16> = OsStr::new(&resolved).encode_wide().chain(Some(0)).collect();
    let ret = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if ret.0 as isize <= 32 {
        BuiltinOutput {
            exit_code: 1,
            stderr: format!("open: ShellExecuteW failed for '{resolved}'\n"),
            ..Default::default()
        }
    } else {
        BuiltinOutput::default()
    }
}

fn set_clipboard_text_raw(text: &str) -> Result<(), String> {
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let bytes = wide.len() * 2;

    unsafe {
        OpenClipboard(None).map_err(|e| format!("OpenClipboard: {e}"))?;
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| {
            let _ = CloseClipboard();
            format!("GlobalAlloc: {e}")
        })?;
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err("GlobalLock returned null".to_owned());
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) {
            let _ = CloseClipboard();
            return Err(format!("SetClipboardData: {e}"));
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

fn get_clipboard_text_raw() -> Result<String, String> {
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
    use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};

    const CF_UNICODETEXT: u32 = 13;
    unsafe {
        OpenClipboard(None).map_err(|e| format!("OpenClipboard: {e}"))?;
        let handle = match GetClipboardData(CF_UNICODETEXT) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseClipboard();
                return Ok(String::new());
            }
        };
        let hglobal = HGLOBAL(handle.0);
        let ptr = GlobalLock(hglobal) as *const u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Ok(String::new());
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let slice = std::slice::from_raw_parts(ptr, len);
        let text = String::from_utf16_lossy(slice);
        let _ = GlobalUnlock(hglobal);
        let _ = CloseClipboard();
        Ok(text.replace("\r\n", "\n"))
    }
}
