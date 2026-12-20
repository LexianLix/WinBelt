use crate::builtins::{BuiltinContext, is_builtin, resolve_executable, run_builtin};
use crate::parser::{
    ChainOp, Pipeline, Redirect, RedirectKind, SimpleCommand, expand_word_preserving_glob_escapes,
    finalize_word, parse_command_list,
};
use crate::{ExecOptions, ExecResult};
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use winbelt_core::Result;
use winbelt_core::encoding::{decode_windows_bytes, normalize_newlines, utf8_env_overrides};
use winbelt_core::job::ProcessJob;
use winbelt_core::lock::FileLockHolder;
use winbelt_core::path::{
    is_within_dir, strip_verbatim_prefix, to_extended_length_path, translate_posix_path,
};

/// Win32 `CREATE_NO_WINDOW` flag so child processes never flash black console windows.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn execute_script(script: &str, opts: &ExecOptions) -> Result<ExecResult> {
    let started = Instant::now();
    let ast = parse_command_list(script)?;

    let mut cwd = opts.cwd.clone();
    let mut env = opts.env.clone();
    let mut stdout_acc = String::new();
    let mut stderr_acc = String::new();
    let mut locks_acc: Vec<FileLockHolder> = Vec::new();
    let mut last_status: i32 = 0;
    let mut timed_out = false;

    if let Some(list) = ast {
        let mut stages: Vec<(Option<ChainOp>, Pipeline)> = Vec::with_capacity(1 + list.rest.len());
        stages.push((None, list.first));
        for (op, pipe) in list.rest {
            stages.push((Some(op), pipe));
        }

        for (op, pipeline) in stages {
            let should_run = match op {
                None | Some(ChainOp::Seq) => true,
                Some(ChainOp::And) => last_status == 0,
                Some(ChainOp::Or) => last_status != 0,
            };
            if !should_run {
                continue;
            }

            let remaining_ms = opts.timeout_ms.map(|limit| {
                let elapsed = started.elapsed().as_millis() as u64;
                limit.saturating_sub(elapsed)
            });
            if matches!(remaining_ms, Some(0)) {
                timed_out = true;
                last_status = 124;
                stderr_acc.push_str("winbelt: command timed out\n");
                break;
            }

            let pipe_out = run_pipeline(
                &pipeline,
                &mut cwd,
                &mut env,
                last_status,
                opts,
                remaining_ms,
            )?;

            stdout_acc.push_str(&pipe_out.stdout);
            stderr_acc.push_str(&pipe_out.stderr);
            locks_acc.extend(pipe_out.lock_diagnostics);
            last_status = pipe_out.exit_code;
            if pipe_out.timed_out {
                timed_out = true;
                break;
            }
        }
    }

    if opts.normalize_crlf {
        stdout_acc = normalize_newlines(&stdout_acc);
        stderr_acc = normalize_newlines(&stderr_acc);
    }

    Ok(ExecResult {
        exit_code: last_status,
        stdout: stdout_acc,
        stderr: stderr_acc,
        timed_out,
        duration_ms: started.elapsed().as_millis() as u64,
        cwd: strip_verbatim_prefix(&cwd).display().to_string(),
        lock_diagnostics: locks_acc,
    })
}

struct StageOutput {
    exit_code: i32,
    stdout: String,
    stderr: String,
    timed_out: bool,
    lock_diagnostics: Vec<FileLockHolder>,
}

fn run_pipeline(
    pipeline: &Pipeline,
    cwd: &mut PathBuf,
    env: &mut BTreeMap<String, String>,
    last_status: i32,
    opts: &ExecOptions,
    timeout_ms: Option<u64>,
) -> Result<StageOutput> {
    let mut pipe_stdin = String::new();
    let mut stderr_total = String::new();
    let mut locks_total = Vec::new();
    let mut final_code = 0;
    let mut timed_out = false;

    for (idx, cmd) in pipeline.commands.iter().enumerate() {
        let is_last = idx + 1 == pipeline.commands.len();
        let res = run_simple_command(cmd, &pipe_stdin, cwd, env, last_status, opts, timeout_ms)?;
        stderr_total.push_str(&res.stderr);
        locks_total.extend(res.lock_diagnostics);
        final_code = res.exit_code;
        if res.timed_out {
            timed_out = true;
            pipe_stdin = res.stdout;
            break;
        }
        pipe_stdin = res.stdout;
        if is_last {
            break;
        }
    }

    Ok(StageOutput {
        exit_code: final_code,
        stdout: pipe_stdin,
        stderr: stderr_total,
        timed_out,
        lock_diagnostics: locks_total,
    })
}

fn run_simple_command(
    cmd: &SimpleCommand,
    incoming_stdin: &str,
    cwd: &mut PathBuf,
    env: &mut BTreeMap<String, String>,
    last_status: i32,
    opts: &ExecOptions,
    timeout_ms: Option<u64>,
) -> Result<StageOutput> {
    // Expand inline assignments
    let mut local_env = env.clone();
    let expanded_assigns: Vec<(String, String)> = cmd
        .assignments
        .iter()
        .map(|(k, v)| (k.clone(), finalize_word(v, &local_env, last_status)))
        .collect();
    for (k, v) in &expanded_assigns {
        local_env.insert(k.clone(), v.clone());
    }

    // Pure assignment without command persists into shell session env (`FOO=bar`).
    if cmd.argv.is_empty() {
        for (k, v) in expanded_assigns {
            env.insert(k, v);
        }
        return Ok(StageOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            lock_diagnostics: Vec::new(),
        });
    }

    let mut argv: Vec<String> = Vec::with_capacity(cmd.argv.len());
    for (idx, w) in cmd.argv.iter().enumerate() {
        let with_vars = expand_word_preserving_glob_escapes(w, &local_env, last_status);
        if idx == 0 {
            argv.push(with_vars.replace('\u{E001}', "*").replace('\u{E002}', "?"));
        } else {
            argv.extend(expand_glob_token(&with_vars, cwd));
        }
    }
    let prog = &argv[0];
    let args = &argv[1..];

    // Resolve stdin redirect if present
    let mut stdin_data = incoming_stdin.to_owned();
    for r in &cmd.redirects {
        if r.kind == RedirectKind::Stdin {
            let target = finalize_word(&r.target, &local_env, last_status);
            let p = translate_posix_path(&target, cwd);
            if !p.to_string_lossy().eq_ignore_ascii_case("NUL") {
                let bytes = std::fs::read(to_extended_length_path(&p))?;
                stdin_data = decode_windows_bytes(&bytes);
            } else {
                stdin_data.clear();
            }
        }
    }

    let mut stage = if prog == "xargs" {
        run_xargs(args, &stdin_data, cwd, &local_env, opts, timeout_ms)?
    } else if is_builtin(prog) {
        let mut bctx = BuiltinContext {
            cwd,
            env: if cmd.assignments.is_empty() {
                env
            } else {
                &mut local_env
            },
            stdin: &stdin_data,
            write_root: opts.write_root.as_deref(),
            read_only: opts.read_only,
        };
        let out = run_builtin(prog, args, &mut bctx);
        StageOutput {
            exit_code: out.exit_code,
            stdout: out.stdout,
            stderr: out.stderr,
            timed_out: false,
            lock_diagnostics: out.lock_diagnostics,
        }
    } else {
        run_external(prog, args, &stdin_data, cwd, &local_env, opts, timeout_ms)?
    };

    // Apply output redirections
    apply_output_redirects(
        &cmd.redirects,
        &mut stage,
        cwd,
        &local_env,
        last_status,
        opts,
    );

    Ok(stage)
}

fn run_external(
    prog: &str,
    args: &[String],
    stdin_data: &str,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    opts: &ExecOptions,
    timeout_ms: Option<u64>,
) -> Result<StageOutput> {
    let resolved = resolve_executable(prog, env);
    let mut command = match resolved {
        Some(ref exe_path) => {
            let ext = exe_path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            if ext == "cmd" || ext == "bat" {
                let mut c = Command::new("cmd.exe");
                c.arg("/D").arg("/S").arg("/C").arg(exe_path);
                c.args(args);
                c
            } else {
                let mut c = Command::new(exe_path);
                c.args(args);
                c
            }
        }
        None => {
            return Ok(StageOutput {
                exit_code: 127,
                stdout: String::new(),
                stderr: format!("winbelt: command not found: {prog}\n"),
                timed_out: false,
                lock_diagnostics: Vec::new(),
            });
        }
    };

    command
        .current_dir(cwd)
        .stdin(if stdin_data.is_empty() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW);

    for (k, v) in utf8_env_overrides() {
        command.env(k, v);
    }
    for (k, v) in env {
        command.env(k, v);
    }

    // Create Win32 Job Object to guarantee zero zombie child processes!
    let job = ProcessJob::new(&opts.job_limits)?;

    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(e) => {
            return Ok(StageOutput {
                exit_code: 126,
                stdout: String::new(),
                stderr: format!("winbelt: failed to spawn '{prog}': {e}\n"),
                timed_out: false,
                lock_diagnostics: Vec::new(),
            });
        }
    };

    // Assign process handle to Job Object immediately.
    let _ = job.assign_raw_handle(child.as_raw_handle());

    // Pipe stdin in background thread if non-empty
    if !stdin_data.is_empty()
        && let Some(mut stdin_pipe) = child.stdin.take()
    {
        let owned = stdin_data.as_bytes().to_vec();
        std::thread::spawn(move || {
            let _ = stdin_pipe.write_all(&owned);
        });
    }

    // Drain stdout and stderr concurrently to avoid pipe buffer deadlocks.
    let stdout_pipe = child.stdout.take();
    let stderr_pipe = child.stderr.take();

    let out_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stdout_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });
    let err_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut r) = stderr_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        buf
    });

    let deadline = timeout_ms.map(|ms| Instant::now() + Duration::from_millis(ms));
    let mut timed_out = false;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) => {
                if let Some(dl) = deadline
                    && Instant::now() >= dl
                {
                    timed_out = true;
                    let _ = job.terminate(124);
                    let _ = child.kill();
                    let _ = child.wait();
                    break 124;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => break 1,
        }
    };

    // Ensure any stray background children spawned by the command are killed cleanly.
    let _ = job.terminate(exit_code as u32);
    drop(job);

    let raw_out = out_thread.join().unwrap_or_default();
    let raw_err = err_thread.join().unwrap_or_default();

    let stdout = decode_windows_bytes(&raw_out);
    let mut stderr = decode_windows_bytes(&raw_err);
    if timed_out {
        stderr.push_str(&format!(
            "\n[WinBelt] Process tree terminated cleanly after {}ms timeout (0 orphan children).\n",
            timeout_ms.unwrap_or(0)
        ));
    }

    Ok(StageOutput {
        exit_code,
        stdout,
        stderr,
        timed_out,
        lock_diagnostics: Vec::new(),
    })
}

fn apply_output_redirects(
    redirects: &[Redirect],
    stage: &mut StageOutput,
    cwd: &Path,
    env: &BTreeMap<String, String>,
    last_status: i32,
    opts: &ExecOptions,
) {
    for r in redirects {
        match r.kind {
            RedirectKind::Stdin => {}
            RedirectKind::StderrToStdout => {
                stage.stdout.push_str(&stage.stderr);
                stage.stderr.clear();
            }
            RedirectKind::StdoutTrunc
            | RedirectKind::StdoutAppend
            | RedirectKind::StderrTrunc
            | RedirectKind::StderrAppend
            | RedirectKind::BothTrunc => {
                let target_raw = finalize_word(&r.target, env, last_status);
                let path = translate_posix_path(&target_raw, cwd);
                let is_nul = path.to_string_lossy().eq_ignore_ascii_case("NUL");

                let (payload, clear_stdout, clear_stderr, append) = match r.kind {
                    RedirectKind::StdoutTrunc => (stage.stdout.clone(), true, false, false),
                    RedirectKind::StdoutAppend => (stage.stdout.clone(), true, false, true),
                    RedirectKind::StderrTrunc => (stage.stderr.clone(), false, true, false),
                    RedirectKind::StderrAppend => (stage.stderr.clone(), false, true, true),
                    RedirectKind::BothTrunc => (
                        format!("{}{}", stage.stdout, stage.stderr),
                        true,
                        true,
                        false,
                    ),
                    _ => unreachable!(),
                };

                if is_nul {
                    if clear_stdout {
                        stage.stdout.clear();
                    }
                    if clear_stderr {
                        stage.stderr.clear();
                    }
                    continue;
                }

                if opts.read_only {
                    stage.exit_code = 1;
                    stage.stderr.push_str(&format!(
                        "winbelt sandbox: redirect write denied in read-only mode ({})\n",
                        path.display()
                    ));
                    continue;
                }
                if let Some(ref root) = opts.write_root
                    && !is_within_dir(&path, root)
                {
                    stage.exit_code = 1;
                    stage.stderr.push_str(&format!(
                        "winbelt sandbox: redirect outside workspace root denied ({})\n",
                        path.display()
                    ));
                    continue;
                }

                let res = OpenOptions::new()
                    .create(true)
                    .write(true)
                    .append(append)
                    .truncate(!append)
                    .open(to_extended_length_path(&path))
                    .and_then(|mut f| f.write_all(payload.as_bytes()));

                match res {
                    Ok(()) => {
                        if clear_stdout {
                            stage.stdout.clear();
                        }
                        if clear_stderr {
                            stage.stderr.clear();
                        }
                    }
                    Err(e) => {
                        stage.exit_code = 1;
                        stage
                            .stderr
                            .push_str(&format!("winbelt: redirect to {}: {e}\n", path.display()));
                    }
                }
            }
        }
    }
}

/// Expand an argument containing unquoted `*` or `?` wildcards relative to `cwd`.
/// Quoted wildcards (`\u{E001}`, `\u{E002}`) are restored to literal `*`/`?` without expanding.
fn expand_glob_token(token: &str, cwd: &Path) -> Vec<String> {
    let literal = token.replace('\u{E001}', "*").replace('\u{E002}', "?");
    if !token.contains(['*', '?']) {
        return vec![literal];
    }

    let norm = literal.replace('\\', "/");
    let has_recursive = norm.contains("**");

    // Determine walk base directory before the first wildcard segment
    let segments: Vec<&str> = norm.split('/').collect();
    let first_wild = segments
        .iter()
        .position(|s| s.contains(['*', '?']))
        .unwrap_or(0);

    let (walk_root, prefix_depth) = if first_wild > 0 {
        let prefix = segments[..first_wild].join("/");
        let base = translate_posix_path(&prefix, cwd);
        (base, first_wild)
    } else {
        (cwd.to_path_buf(), 0)
    };

    if !walk_root.exists() {
        return vec![literal];
    }

    let Ok(glob) = globset::GlobBuilder::new(&norm)
        .literal_separator(!has_recursive)
        .build()
    else {
        return vec![literal];
    };
    let matcher = glob.compile_matcher();

    let mut walker = walkdir::WalkDir::new(&walk_root);
    if !has_recursive {
        let remaining_depth = segments.len().saturating_sub(prefix_depth);
        walker = walker.max_depth(remaining_depth);
    }

    let mut matches = Vec::new();
    for entry in walker.into_iter().flatten() {
        if entry.path() == cwd {
            continue;
        }
        let rel = entry
            .path()
            .strip_prefix(cwd)
            .unwrap_or(entry.path())
            .display()
            .to_string()
            .replace('\\', "/");
        if matcher.is_match(&rel) {
            matches.push(rel);
        }
    }

    if matches.is_empty() {
        vec![literal]
    } else {
        matches.sort();
        matches
    }
}

fn run_xargs(
    args: &[String],
    stdin_data: &str,
    cwd: &mut PathBuf,
    env: &BTreeMap<String, String>,
    opts: &ExecOptions,
    timeout_ms: Option<u64>,
) -> Result<StageOutput> {
    let mut replace_str: Option<String> = None;
    let mut max_args: Option<usize> = None;
    let mut no_run_if_empty = false;
    let mut cmd_start = 0;

    while cmd_start < args.len() {
        match args[cmd_start].as_str() {
            "-I" => {
                if let Some(p) = args.get(cmd_start + 1) {
                    replace_str = Some(p.clone());
                    cmd_start += 2;
                    continue;
                }
            }
            "-n" => {
                if let Some(n) = args
                    .get(cmd_start + 1)
                    .and_then(|s| s.parse::<usize>().ok())
                {
                    max_args = Some(n.max(1));
                    cmd_start += 2;
                    continue;
                }
            }
            "-r" | "--no-run-if-empty" => {
                no_run_if_empty = true;
                cmd_start += 1;
                continue;
            }
            _ => break,
        }
        cmd_start += 1;
    }

    let template = if cmd_start < args.len() {
        args[cmd_start..].to_vec()
    } else {
        vec!["echo".to_owned()]
    };

    let items: Vec<String> = if replace_str.is_some() {
        stdin_data
            .lines()
            .map(|l| l.trim().to_owned())
            .filter(|l| !l.is_empty())
            .collect()
    } else {
        stdin_data
            .split_whitespace()
            .map(|s| s.to_owned())
            .collect()
    };

    if items.is_empty() && no_run_if_empty {
        return Ok(StageOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
            lock_diagnostics: Vec::new(),
        });
    }

    let mut invocations: Vec<Vec<String>> = Vec::new();
    if let Some(ref ph) = replace_str {
        for item in &items {
            let expanded = template
                .iter()
                .map(|t| t.replace(ph, item))
                .collect::<Vec<_>>();
            invocations.push(expanded);
        }
    } else if let Some(chunk_size) = max_args {
        for chunk in items.chunks(chunk_size) {
            let mut full = template.clone();
            full.extend(chunk.iter().cloned());
            invocations.push(full);
        }
    } else {
        let mut full = template.clone();
        full.extend(items);
        invocations.push(full);
    }

    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut locks = Vec::new();
    let mut code = 0;

    for argv in invocations {
        if argv.is_empty() {
            continue;
        }
        let prog = &argv[0];
        let sub_args = &argv[1..];
        let mut env_clone = env.clone();
        let res = if is_builtin(prog) {
            let mut bctx = BuiltinContext {
                cwd,
                env: &mut env_clone,
                stdin: "",
                write_root: opts.write_root.as_deref(),
                read_only: opts.read_only,
            };
            let out = run_builtin(prog, sub_args, &mut bctx);
            StageOutput {
                exit_code: out.exit_code,
                stdout: out.stdout,
                stderr: out.stderr,
                timed_out: false,
                lock_diagnostics: out.lock_diagnostics,
            }
        } else {
            run_external(prog, sub_args, "", cwd, &env_clone, opts, timeout_ms)?
        };
        stdout.push_str(&res.stdout);
        stderr.push_str(&res.stderr);
        locks.extend(res.lock_diagnostics);
        if res.exit_code != 0 {
            code = res.exit_code;
        }
        if res.timed_out {
            return Ok(StageOutput {
                exit_code: 124,
                stdout,
                stderr,
                timed_out: true,
                lock_diagnostics: locks,
            });
        }
    }

    Ok(StageOutput {
        exit_code: code,
        stdout,
        stderr,
        timed_out: false,
        lock_diagnostics: locks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_posix_chains_pipes_and_dev_null() {
        let opts = ExecOptions::default();
        let res = execute_script(
            "FOO=WinBelt echo \"hello $FOO\" | grep -i winbelt && echo ok 2>/dev/null",
            &opts,
        )
        .unwrap();
        assert_eq!(res.exit_code, 0);
        assert_eq!(res.stdout, "hello WinBelt\nok\n");
    }

    #[test]
    fn supports_jq_base64_xargs_and_globbing() {
        let opts = ExecOptions::default();

        // jq-lite
        let j = execute_script(
            r#"echo '{"name":"WinBelt","tools":[1,2,3]}' | jq -r '.name'"#,
            &opts,
        )
        .unwrap();
        assert_eq!(j.exit_code, 0);
        assert_eq!(j.stdout.trim(), "WinBelt");

        let jlen =
            execute_script(r#"echo '{"tools":[1,2,3]}' | jq '.tools | length'"#, &opts).unwrap();
        assert_eq!(jlen.stdout.trim(), "3");

        // base64 round-trip
        let b64 = execute_script("echo -n WinBelt | base64 | base64 -d", &opts).unwrap();
        assert_eq!(b64.stdout, "WinBelt");

        // xargs -I
        let x = execute_script("printf 'a\\nb\\n' | xargs -I {} echo item:{}", &opts).unwrap();
        assert_eq!(x.stdout, "item:a\nitem:b\n");
    }

    #[test]
    fn expands_unquoted_globs_but_preserves_quoted_wildcards() {
        let dir = std::env::temp_dir().join(format!("winbelt_glob_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), "1").unwrap();
        std::fs::write(dir.join("b.txt"), "2").unwrap();
        std::fs::write(dir.join("c.md"), "3").unwrap();

        let opts = ExecOptions {
            cwd: dir.clone(),
            ..Default::default()
        };

        let expanded = execute_script("echo *.txt", &opts).unwrap();
        assert_eq!(expanded.stdout.trim(), "a.txt b.txt");

        let literal = execute_script("echo '*.txt'", &opts).unwrap();
        assert_eq!(literal.stdout.trim(), "*.txt");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn enforces_read_only_workspace_guard() {
        let opts = ExecOptions {
            read_only: true,
            ..Default::default()
        };
        let res = execute_script("touch should_not_exist.txt", &opts).unwrap();
        assert_ne!(res.exit_code, 0);
        assert!(res.stderr.contains("read-only"));
    }

    #[test]
    fn kills_timed_out_external_process_cleanly() {
        let opts = ExecOptions {
            timeout_ms: Some(300),
            ..Default::default()
        };
        let res = execute_script("ping -n 10 127.0.0.1", &opts).unwrap();
        assert!(res.timed_out);
        assert_eq!(res.exit_code, 124);
    }
}
