use crate::builtins::{BuiltinContext, is_builtin, resolve_executable, run_builtin};
use crate::parser::{
    ChainOp, Pipeline, SimpleCommand, expand_word_preserving_glob_escapes, finalize_word,
    parse_command_list,
};
use crate::{ExecOptions, ExecResult};
use std::collections::BTreeMap;
#[path = "stream.rs"]
mod stream;
use std::fs::File;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};
use stream::Ports;
use winbelt_core::Result;
use winbelt_core::encoding::{decode_windows_bytes, normalize_newlines, utf8_env_overrides};
use winbelt_core::job::ProcessJob;
use winbelt_core::lock::FileLockHolder;
use winbelt_core::path::{strip_verbatim_prefix, translate_posix_path};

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
    let mut budget = opts.max_output_bytes;
    let mut output_truncated = false;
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
                winbelt_core::capture::append(
                    &mut stderr_acc,
                    b"winbelt: command timed out\n",
                    &mut budget,
                    &mut output_truncated,
                );
                break;
            }

            let (pipe_out, out, err) =
                stream::capture(budget, opts.live_output, |stdout, stderr| {
                    run_pipeline(
                        &pipeline,
                        &mut cwd,
                        &mut env,
                        last_status,
                        opts,
                        deadline,
                        (stdout, stderr),
                    )
                })?;
            if opts.live_output {
                budget -= out.forwarded + err.forwarded;
            }
            output_truncated |= out.truncated || err.truncated;
            winbelt_core::capture::append(
                &mut stdout_acc,
                &out.bytes,
                &mut budget,
                &mut output_truncated,
            );
            winbelt_core::capture::append(
                &mut stderr_acc,
                &err.bytes,
                &mut budget,
                &mut output_truncated,
            );
            if output_truncated {
                budget = 0;
            }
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
        output_truncated,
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
    timed_out: bool,
    lock_diagnostics: Vec<FileLockHolder>,
}

struct Stage<'a> {
    ports: Ports,
    opts: &'a ExecOptions,
    deadline: Option<Instant>,
    index: usize,
    stop_before: &'a AtomicUsize,
}

impl Stage<'_> {
    fn cancelled(&self) -> bool {
        self.index < self.stop_before.load(Ordering::Acquire)
    }
}

fn run_pipeline(
    pipeline: &Pipeline,
    cwd: &mut PathBuf,
    env: &mut BTreeMap<String, String>,
    last_status: i32,
    opts: &ExecOptions,
    deadline: Option<Instant>,
    sinks: (File, File),
) -> Result<StageOutput> {
    let (stdout, mut stderr) = sinks;
    let stop_before = AtomicUsize::new(0);
    if pipeline.commands.len() > 128 {
        return Err(std::io::Error::other("pipeline exceeds 128 stages").into());
    }
    let mut input = File::open("NUL")?;
    let mut stages = Vec::new();
    // Build every edge before starting workers. No parent copy of a pipe may
    // survive the handoff: otherwise EOF and broken-pipe delivery can deadlock.
    for (index, cmd) in pipeline.commands.iter().enumerate() {
        let (next, output) = if index + 1 == pipeline.commands.len() {
            (File::open("NUL")?, stdout.try_clone()?)
        } else {
            stream::pipe()?
        };
        stages.push((
            cmd,
            Stage {
                ports: Ports {
                    input,
                    output,
                    error: stderr.try_clone()?,
                },
                opts,
                deadline,
                index,
                stop_before: &stop_before,
            },
        ));
        input = next;
    }
    drop(stdout);
    let mut result = thread::scope(|scope| -> Result<StageOutput> {
        let mut workers = Vec::new();
        let mut result = StageOutput::default();
        let single = stages.len() == 1;
        for (cmd, mut stage) in stages {
            if single {
                return run_stage(cmd, cwd, env, last_status, &mut stage);
            }
            // A pipeline stage has subshell-local cwd/environment.
            let (mut dir, mut vars) = (cwd.clone(), env.clone());
            workers.push(thread::Builder::new().spawn_scoped(scope, move || {
                run_stage(cmd, &mut dir, &mut vars, last_status, &mut stage)
            })?);
        }
        for worker in workers {
            let stage = worker
                .join()
                .map_err(|_| std::io::Error::other("pipeline worker panicked"))??;
            result.exit_code = stage.exit_code;
            result.timed_out |= stage.timed_out;
            result.lock_diagnostics.extend(stage.lock_diagnostics);
        }
        Ok(result)
    })?;
    if result.timed_out || expired(deadline) {
        result.timed_out = true;
        result.exit_code = 124;
        writeln!(stderr, "winbelt: command timed out")?;
    }
    Ok(result)
}

fn run_stage(
    cmd: &SimpleCommand,
    cwd: &mut PathBuf,
    env: &mut BTreeMap<String, String>,
    last_status: i32,
    stage: &mut Stage<'_>,
) -> Result<StageOutput> {
    match run_simple_command(cmd, cwd, env, last_status, stage) {
        Err(winbelt_core::WinBeltError::Io(e)) => {
            if e.kind() != std::io::ErrorKind::BrokenPipe {
                let _ = writeln!(stage.ports.error, "winbelt: {e}");
            }
            Ok(StageOutput {
                exit_code: 1,
                ..Default::default()
            })
        }
        other => other,
    }
}

fn run_simple_command(
    cmd: &SimpleCommand,
    cwd: &mut PathBuf,
    env: &mut BTreeMap<String, String>,
    last_status: i32,
    stage: &mut Stage<'_>,
) -> Result<StageOutput> {
    let opts = stage.opts;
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
    for r in &cmd.redirects {
        let target = finalize_word(&r.target, &local_env, last_status);
        let path = translate_posix_path(&target, cwd);
        if let Err(e) = stage.ports.open(&r.kind, &path, opts) {
            writeln!(
                stage.ports.error,
                "winbelt: redirect {}: {e}",
                path.display()
            )?;
            return Ok(StageOutput {
                exit_code: 1,
                ..Default::default()
            });
        }
    }
    if expired(stage.deadline) || stage.cancelled() {
        return Ok(StageOutput::default());
    }
    // Pure assignment without command persists into shell session env (`FOO=bar`).
    if cmd.argv.is_empty() {
        for (k, v) in expanded_assigns {
            env.insert(k, v);
        }
        return Ok(StageOutput::default());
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

    if !is_builtin(prog) && prog != "xargs" {
        return run_external(prog, args, cwd, &local_env, stage);
    }
    if let Some(code) = stream::builtin(prog, args, cwd, stage)? {
        return Ok(StageOutput {
            exit_code: code,
            ..Default::default()
        });
    }
    // Whole-input transforms never consume an unbounded intermediate stream.
    let mut data = Vec::new();
    if !matches!(
        prog.as_str(),
        "echo"
            | "printf"
            | "pwd"
            | "export"
            | "cd"
            | "true"
            | "false"
            | "unset"
            | "env"
            | "ls"
            | "find"
            | "seq"
    ) {
        (&stage.ports.input)
            .take(stream::BUFFER_LIMIT + 1)
            .read_to_end(&mut data)?;
        if data.len() as u64 > stream::BUFFER_LIMIT {
            stage.stop_before.fetch_max(stage.index, Ordering::Release);
            writeln!(
                stage.ports.error,
                "winbelt: {prog}: buffered input exceeds 8 MiB"
            )?;
            return Ok(StageOutput {
                exit_code: 1,
                ..Default::default()
            });
        }
    }
    let stdin = decode_windows_bytes(&data);
    if prog == "xargs" {
        stage.ports.input = File::open("NUL")?;
        return run_xargs(args, &stdin, cwd, &local_env, stage);
    }
    let mut ctx = BuiltinContext {
        cwd,
        env: if cmd.assignments.is_empty() {
            env
        } else {
            &mut local_env
        },
        stdin: &stdin,
        write_root: opts.write_root.as_deref(),
        read_only: opts.read_only,
    };
    stage.ports.emit(run_builtin(prog, args, &mut ctx))
}

impl Ports {
    fn emit(&mut self, out: crate::builtins::BuiltinOutput) -> Result<StageOutput> {
        self.output.write_all(out.stdout.as_bytes())?;
        self.error.write_all(out.stderr.as_bytes())?;
        Ok(StageOutput {
            exit_code: out.exit_code,
            lock_diagnostics: out.lock_diagnostics,
            timed_out: false,
        })
    }
}

fn run_external(
    prog: &str,
    args: &[String],
    cwd: &Path,
    env: &BTreeMap<String, String>,
    stage: &mut Stage<'_>,
) -> Result<StageOutput> {
    let opts = stage.opts;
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
            writeln!(stage.ports.error, "winbelt: command not found: {prog}")?;
            return Ok(StageOutput {
                exit_code: 127,
                ..Default::default()
            });
        }
    };
    command
        .current_dir(cwd)
        .stdin(stage.ports.input.try_clone()?)
        .stdout(stage.ports.output.try_clone()?)
        .stderr(stage.ports.error.try_clone()?)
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
            writeln!(stage.ports.error, "winbelt: failed to spawn '{prog}': {e}")?;
            return Ok(StageOutput {
                exit_code: 126,
                ..Default::default()
            });
        }
    };
    drop(command);
    if let Err(e) = job.assign_raw_handle(child.as_raw_handle()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(e);
    }
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(StageOutput {
                exit_code: status.code().unwrap_or(1),
                ..Default::default()
            });
        }
        let timed_out = expired(stage.deadline);
        if timed_out || stage.cancelled() {
            let _ = job.terminate(124);
            let _ = child.kill();
            let _ = child.wait();
            return Ok(StageOutput {
                exit_code: 124,
                timed_out,
                ..Default::default()
            });
        }
        thread::sleep(Duration::from_millis(5));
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
    stage: &mut Stage<'_>,
) -> Result<StageOutput> {
    let opts = stage.opts;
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
        return Ok(StageOutput::default());
    }

    // Build only one invocation at a time, even for a large -I template.
    let size = if replace_str.is_some() {
        1
    } else {
        max_args.unwrap_or(items.len().max(1))
    };
    let invocations = items
        .chunks(size)
        .map(|chunk| {
            if let Some(ph) = &replace_str {
                template.iter().map(|t| t.replace(ph, &chunk[0])).collect()
            } else {
                let mut full = template.clone();
                full.extend_from_slice(chunk);
                full
            }
        })
        .chain(
            (items.is_empty() && replace_str.is_none() && max_args.is_none())
                .then(|| template.clone()),
        );

    let mut result = StageOutput::default();
    for argv in invocations {
        if stage.cancelled() {
            break;
        }
        if expired(stage.deadline) {
            result.timed_out = true;
            break;
        }
        if argv.is_empty() {
            continue;
        }
        let prog = &argv[0];
        let sub_args = &argv[1..];
        let mut env_clone = env.clone();
        let res = if let Some(code) = stream::builtin(prog, sub_args, cwd, stage)? {
            StageOutput {
                exit_code: code,
                ..Default::default()
            }
        } else if is_builtin(prog) {
            let mut bctx = BuiltinContext {
                cwd,
                env: &mut env_clone,
                stdin: "",
                write_root: opts.write_root.as_deref(),
                read_only: opts.read_only,
            };
            stage.ports.emit(run_builtin(prog, sub_args, &mut bctx))?
        } else {
            run_external(prog, sub_args, cwd, &env_clone, stage)?
        };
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
