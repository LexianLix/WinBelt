use crate::builtins::{BuiltinContext, is_builtin, resolve_executable, run_builtin};
use crate::parser::{
    ChainOp, Pipeline, RedirectKind, SimpleCommand, expand_word_preserving_glob_escapes,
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
    let deadline = opts
        .timeout_ms
        .and_then(|ms| started.checked_add(Duration::from_millis(ms)));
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

            if expired(deadline) {
                timed_out = true;
                last_status = 124;
                stderr_acc.push_str("winbelt: command timed out\n");
                break;
            }

            let pipe_out =
                run_pipeline(&pipeline, &mut cwd, &mut env, last_status, opts, deadline)?;

            stdout_acc.push_str(&decode_windows_bytes(&pipe_out.stdout));
            stderr_acc.push_str(&decode_windows_bytes(&pipe_out.stderr));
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

fn expired(deadline: Option<Instant>) -> bool {
    deadline.is_some_and(|end| Instant::now() >= end)
}

#[derive(Default)]
struct StageOutput {
    exit_code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    timed_out: bool,
    lock_diagnostics: Vec<FileLockHolder>,
}

impl StageOutput {
    fn timeout(&mut self) {
        self.timed_out = true;
        self.exit_code = 124;
        self.stderr
            .extend_from_slice(b"winbelt: command timed out\n");
    }
}

fn run_pipeline(
    pipeline: &Pipeline,
    cwd: &mut PathBuf,
    env: &mut BTreeMap<String, String>,
    last_status: i32,
    opts: &ExecOptions,
    deadline: Option<Instant>,
) -> Result<StageOutput> {
    let mut result = StageOutput::default();
    for cmd in &pipeline.commands {
        if expired(deadline) {
            result.timeout();
            break;
        }
        let stage = run_simple_command(cmd, &result.stdout, cwd, env, last_status, opts, deadline)?;
        result.stderr.extend(stage.stderr);
        result.lock_diagnostics.extend(stage.lock_diagnostics);
        result.stdout = stage.stdout;
        result.exit_code = stage.exit_code;
        if stage.timed_out || expired(deadline) {
            result.timeout();
            break;
        }
    }
    Ok(result)
}

fn run_simple_command(
    cmd: &SimpleCommand,
    incoming_stdin: &[u8],
    cwd: &mut PathBuf,
    env: &mut BTreeMap<String, String>,
    last_status: i32,
    opts: &ExecOptions,
    deadline: Option<Instant>,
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

    // Open redirects before running a command, so failures participate in && and ||.
    let mut input = None;
    let mut outputs = Outputs::default();
    for r in &cmd.redirects {
        let target = finalize_word(&r.target, &local_env, last_status);
        let path = translate_posix_path(&target, cwd);
        let opened = if r.kind == RedirectKind::Stdin {
            if is_null(&path) {
                input = Some(Vec::new());
                Ok(())
            } else {
                std::fs::read(to_extended_length_path(&path)).map(|bytes| input = Some(bytes))
            }
        } else {
            outputs.open(&r.kind, &path, opts)
        };
        if let Err(e) = opened {
            return Ok(StageOutput {
                exit_code: 1,
                stderr: format!("winbelt: redirect {}: {e}\n", path.display()).into_bytes(),
                ..Default::default()
            });
        }
    }
    let stdin_data = input.as_deref().unwrap_or(incoming_stdin);
    if expired(deadline) {
        let mut result = StageOutput::default();
        result.timeout();
        return Ok(result);
    }
    // Pure assignment without command persists into shell session env (`FOO=bar`).
    if cmd.argv.is_empty() {
        for (k, v) in expanded_assigns {
            env.insert(k, v);
        }
        return Ok(StageOutput {
            exit_code: 0,
            stdout: Vec::new(),
            stderr: Vec::new(),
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

    let mut stage = if prog == "xargs" {
        run_xargs(
            args,
            &decode_windows_bytes(stdin_data),
            cwd,
            &local_env,
            opts,
            deadline,
        )?
    } else if is_builtin(prog) {
        let mut bctx = BuiltinContext {
            cwd,
            env: if cmd.assignments.is_empty() {
                env
            } else {
                &mut local_env
            },
            stdin: &decode_windows_bytes(stdin_data),
            write_root: opts.write_root.as_deref(),
            read_only: opts.read_only,
        };
        let out = run_builtin(prog, args, &mut bctx);
        StageOutput {
            exit_code: out.exit_code,
            stdout: out.stdout.into_bytes(),
            stderr: out.stderr.into_bytes(),
            timed_out: false,
            lock_diagnostics: out.lock_diagnostics,
        }
    } else {
        run_external(prog, args, stdin_data, cwd, &local_env, opts, deadline)?
    };

    outputs.write(&mut stage);
    Ok(stage)
}

fn run_external(
    prog: &str,
    args: &[String],
    stdin_data: &[u8],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    opts: &ExecOptions,
    deadline: Option<Instant>,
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
                stdout: Vec::new(),
                stderr: format!("winbelt: command not found: {prog}\n").into_bytes(),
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
                stdout: Vec::new(),
                stderr: format!("winbelt: failed to spawn '{prog}': {e}\n").into_bytes(),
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
        let owned = stdin_data.to_vec();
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

    Ok(StageOutput {
        exit_code,
        stdout: raw_out,
        stderr: raw_err,
        timed_out,
        lock_diagnostics: Vec::new(),
    })
}

fn is_null(path: &Path) -> bool {
    path.to_string_lossy().eq_ignore_ascii_case("NUL")
}

#[derive(Clone, Copy)]
enum Sink {
    Stdout,
    Stderr,
    Null,
    File(usize),
}

struct Outputs {
    stdout: Sink,
    stderr: Sink,
    files: Vec<std::fs::File>,
}

impl Default for Outputs {
    fn default() -> Self {
        Self {
            stdout: Sink::Stdout,
            stderr: Sink::Stderr,
            files: Vec::new(),
        }
    }
}

impl Outputs {
    fn open(
        &mut self,
        kind: &RedirectKind,
        path: &Path,
        opts: &ExecOptions,
    ) -> std::io::Result<()> {
        use RedirectKind::*;
        if *kind == StderrToStdout {
            self.stderr = self.stdout;
            return Ok(());
        }
        let sink = if is_null(path) {
            Sink::Null
        } else {
            if opts.read_only {
                return Err(std::io::Error::other(
                    "redirect write denied in read-only mode",
                ));
            }
            if opts
                .write_root
                .as_ref()
                .is_some_and(|root| !is_within_dir(path, root))
            {
                return Err(std::io::Error::other(
                    "redirect outside workspace root denied",
                ));
            }
            let append = matches!(kind, StdoutAppend | StderrAppend);
            self.files.push(
                OpenOptions::new()
                    .create(true)
                    .write(true)
                    .append(append)
                    .truncate(!append)
                    .open(to_extended_length_path(path))?,
            );
            Sink::File(self.files.len() - 1)
        };
        match kind {
            StdoutTrunc | StdoutAppend => self.stdout = sink,
            StderrTrunc | StderrAppend => self.stderr = sink,
            BothTrunc => {
                self.stdout = sink;
                self.stderr = sink;
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn write(&mut self, stage: &mut StageOutput) {
        if self.files.is_empty()
            && matches!((self.stdout, self.stderr), (Sink::Stdout, Sink::Stderr))
        {
            return;
        }
        for (sink, data) in [
            (self.stdout, std::mem::take(&mut stage.stdout)),
            (self.stderr, std::mem::take(&mut stage.stderr)),
        ] {
            match sink {
                Sink::Stdout => stage.stdout.extend(data),
                Sink::Stderr => stage.stderr.extend(data),
                Sink::Null => (),
                Sink::File(idx) => {
                    if let Err(e) = self.files[idx].write_all(&data) {
                        stage.exit_code = 1;
                        stage
                            .stderr
                            .extend(format!("winbelt: redirect write failed: {e}\n").bytes());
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
    deadline: Option<Instant>,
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
            stdout: Vec::new(),
            stderr: Vec::new(),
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

    let mut result = StageOutput::default();
    for argv in invocations {
        if expired(deadline) {
            result.timed_out = true;
            break;
        }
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
                stdout: out.stdout.into_bytes(),
                stderr: out.stderr.into_bytes(),
                timed_out: false,
                lock_diagnostics: out.lock_diagnostics,
            }
        } else {
            run_external(prog, sub_args, b"", cwd, &env_clone, opts, deadline)?
        };
        result.stdout.extend(res.stdout);
        result.stderr.extend(res.stderr);
        result.lock_diagnostics.extend(res.lock_diagnostics);
        if res.exit_code != 0 {
            result.exit_code = res.exit_code;
        }
        if res.timed_out {
            result.timed_out = true;
            break;
        }
    }
    Ok(result)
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
