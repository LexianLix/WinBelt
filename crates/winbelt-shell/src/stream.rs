use super::{Stage, expired};
use crate::ExecOptions;
use crate::parser::RedirectKind;
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::windows::io::OwnedHandle;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use winbelt_core::Result;
use winbelt_core::encoding::decode_windows_bytes;
use winbelt_core::path::{is_within_dir, to_extended_length_path, translate_posix_path};

pub(super) const BUFFER_LIMIT: u64 = 8 * 1024 * 1024;
const CHUNK: usize = 32 * 1024;

pub(super) struct Ports {
    pub input: File,
    pub output: File,
    pub error: File,
}

pub(super) fn pipe() -> io::Result<(File, File)> {
    let (r, w) = io::pipe()?;
    Ok((
        File::from(OwnedHandle::from(r)),
        File::from(OwnedHandle::from(w)),
    ))
}

impl Ports {
    pub fn open(&mut self, kind: &RedirectKind, path: &Path, opts: &ExecOptions) -> io::Result<()> {
        use RedirectKind::*;
        if *kind == StderrToStdout {
            self.error = self.output.try_clone()?;
            return Ok(());
        }
        let null = path.to_string_lossy().eq_ignore_ascii_case("NUL");
        if *kind == Stdin {
            self.input = if null {
                File::open("NUL")?
            } else {
                File::open(to_extended_length_path(path))?
            };
            return Ok(());
        }
        let file = if null {
            OpenOptions::new().write(true).open("NUL")?
        } else {
            if opts.read_only {
                return Err(io::Error::other("redirect write denied in read-only mode"));
            }
            if opts
                .write_root
                .as_ref()
                .is_some_and(|root| !is_within_dir(path, root))
            {
                return Err(io::Error::other("redirect outside workspace root denied"));
            }
            let append = matches!(kind, StdoutAppend | StderrAppend);
            OpenOptions::new()
                .create(true)
                .write(true)
                .append(append)
                .truncate(!append)
                .open(to_extended_length_path(path))?
        };
        match kind {
            StdoutTrunc | StdoutAppend => self.output = file,
            StderrTrunc | StderrAppend => self.error = file,
            BothTrunc => {
                self.output = file.try_clone()?;
                self.error = file;
            }
            _ => unreachable!(),
        }
        Ok(())
    }
}

use winbelt_core::capture::{Capture, drain};
pub(super) fn capture<T>(
    limit: usize,
    live: bool,
    run: impl FnOnce(File, File) -> Result<T>,
) -> Result<(T, Capture, Capture)> {
    let (out, writer) = pipe()?;
    let (err, error) = pipe()?;
    let remaining = AtomicUsize::new(limit);
    thread::scope(|scope| {
        let a = scope.spawn(|| {
            drain(
                out,
                &remaining,
                live.then_some(&mut io::stdout() as &mut dyn Write),
            )
        });
        let b = scope.spawn(|| {
            drain(
                err,
                &remaining,
                live.then_some(&mut io::stderr() as &mut dyn Write),
            )
        });
        let result = run(writer, error)?;
        Ok((
            result,
            a.join()
                .map_err(|_| io::Error::other("stdout capture failed"))??,
            b.join()
                .map_err(|_| io::Error::other("stderr capture failed"))??,
        ))
    })
}

fn open_input(name: &str, cwd: &Path) -> io::Result<File> {
    File::open(to_extended_length_path(&translate_posix_path(name, cwd)))
}

pub(super) fn builtin(
    prog: &str,
    args: &[String],
    cwd: &Path,
    stage: &mut Stage<'_>,
) -> io::Result<Option<i32>> {
    let ports = &mut stage.ports;
    let mut buf = [0u8; CHUNK];
    match prog {
        "cat" if args.iter().all(|a| a == "-" || !a.starts_with('-')) => {
            for name in args
                .iter()
                .map(String::as_str)
                .chain(args.is_empty().then_some("-"))
            {
                let mut file;
                let input = if name == "-" {
                    &mut ports.input
                } else {
                    file = open_input(name, cwd)?;
                    &mut file
                };
                while !expired(stage.deadline) {
                    let n = input.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    ports.output.write_all(&buf[..n])?;
                }
            }
        }
        "head" => {
            let mut args = args.iter().map(String::as_str).peekable();
            let mut lines = 10usize;
            if let Some(flag) = args.peek().copied()
                && flag.starts_with('-')
                && flag != "-"
            {
                args.next();
                let value = if flag == "-n" {
                    args.next().unwrap_or("")
                } else {
                    flag.trim_start_matches('-').trim_start_matches('n')
                };
                let Ok(n) = value.parse() else {
                    return Ok(None);
                };
                lines = n;
            }
            let name = args.next().unwrap_or("-");
            if args.next().is_some() {
                return Ok(None);
            }
            let mut file;
            let input = if name == "-" {
                &mut ports.input
            } else {
                file = open_input(name, cwd)?;
                &mut file
            };
            while lines > 0 && !expired(stage.deadline) {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                let mut end = n;
                for (i, c) in buf[..n].iter().enumerate() {
                    if *c == b'\n' {
                        lines -= 1;
                        if lines == 0 {
                            end = i + 1;
                            break;
                        }
                    }
                }
                ports.output.write_all(&buf[..end])?;
            }
            if lines == 0 && name == "-" {
                stage.stop_before.fetch_max(stage.index, Ordering::Release);
            }
        }
        "wc" if matches!(args.first().map(String::as_str), Some("-c" | "-l"))
            && args.len() <= 2 =>
        {
            let mut file;
            let name = args.get(1).filter(|s| s.as_str() != "-");
            let input = if let Some(name) = name {
                file = open_input(name, cwd)?;
                &mut file
            } else {
                &mut ports.input
            };
            let mut count = 0u64;
            let mut partial = false;
            while !expired(stage.deadline) {
                let n = input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                if args[0] == "-c" {
                    count += n as u64;
                } else {
                    count += buf[..n].iter().filter(|b| **b == b'\n').count() as u64;
                    partial = buf[n - 1] != b'\n';
                }
            }
            count += u64::from(partial);
            if let Some(name) = name {
                writeln!(
                    ports.output,
                    "{count} {}",
                    translate_posix_path(name, cwd).display()
                )?;
            } else {
                writeln!(ports.output, "{count}")?;
            }
        }
        "grep" | "egrep" | "fgrep" => {
            let grep = match crate::builtins::parse_grep(args, cwd, prog == "fgrep") {
                Ok(g) => g,
                Err(e) => {
                    ports.error.write_all(e.stderr.as_bytes())?;
                    return Ok(Some(e.exit_code));
                }
            };
            if grep.recursive || !grep.targets.is_empty() {
                return Ok(None);
            }
            let mut reader = BufReader::new(&ports.input);
            let mut line = Vec::new();
            let (mut number, mut count) = (0usize, 0usize);
            while !expired(stage.deadline) {
                line.clear();
                let n = (&mut reader)
                    .take(BUFFER_LIMIT + 1)
                    .read_until(b'\n', &mut line)?;
                if n == 0 {
                    break;
                }
                if n as u64 > BUFFER_LIMIT {
                    stage.stop_before.fetch_max(stage.index, Ordering::Release);
                    return Err(io::Error::other("grep: input line exceeds 8 MiB"));
                }
                number += 1;
                let text = decode_windows_bytes(&line);
                let text = text.strip_suffix('\n').unwrap_or(&text);
                let text = text.strip_suffix('\r').unwrap_or(text);
                if grep.regex.is_match(text) ^ grep.invert {
                    count += 1;
                    if !grep.count_only {
                        if grep.line_numbers {
                            write!(ports.output, "{number}:")?;
                        }
                        writeln!(ports.output, "{text}")?;
                    }
                }
            }
            if grep.count_only {
                writeln!(ports.output, "{count}")?;
            }
            return Ok(Some(i32::from(count == 0)));
        }
        "sleep" if !args.is_empty() => {
            let a = &args[0];
            let secs = if let Some(ms) = a.strip_suffix("ms") {
                ms.parse::<f64>().map(|v| v / 1000.)
            } else {
                a.trim_end_matches('s').parse::<f64>()
            };
            let Some(duration) = secs
                .ok()
                .and_then(|n| std::time::Duration::try_from_secs_f64(n).ok())
            else {
                writeln!(ports.error, "sleep: invalid duration '{a}'")?;
                return Ok(Some(1));
            };
            let start = std::time::Instant::now();
            while start.elapsed() < duration && !expired(stage.deadline) && !stage.cancelled() {
                thread::sleep(
                    duration
                        .saturating_sub(start.elapsed())
                        .min(std::time::Duration::from_millis(10)),
                );
            }
        }
        "tr" if args.len() == 2 && args.iter().all(|s| s.is_ascii()) => {
            let delete = args[0] == "-d";
            let from = crate::builtins::expand_tr_set(&args[usize::from(delete)]);
            let to = crate::builtins::expand_tr_set(&args[1]);
            let mut map: [Option<u8>; 256] = std::array::from_fn(|i| Some(i as u8));
            for (i, c) in from.into_iter().enumerate().rev() {
                if !c.is_ascii() {
                    return Ok(None);
                }
                if delete {
                    map[c as usize] = None;
                } else if let Some(repl) = to.get(i).or(to.last()) {
                    if !repl.is_ascii() {
                        return Ok(None);
                    }
                    map[c as usize] = Some(*repl as u8);
                }
            }
            while !expired(stage.deadline) {
                let n = ports.input.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                let mut end = 0;
                for i in 0..n {
                    if let Some(c) = map[buf[i] as usize] {
                        buf[end] = c;
                        end += 1;
                    }
                }
                ports.output.write_all(&buf[..end])?;
            }
        }
        "seq" => {
            let nums: Vec<i64> = args.iter().filter_map(|a| a.parse().ok()).collect();
            let (mut n, step, end) = match nums.as_slice() {
                [end] => (1, 1, *end),
                [start, end] => (*start, 1, *end),
                [start, step, end] if *step != 0 => (*start, *step, *end),
                _ => return Ok(None),
            };
            let mut writer = BufWriter::with_capacity(CHUNK, &ports.output);
            while (if step > 0 { n <= end } else { n >= end })
                && !expired(stage.deadline)
                && stage.index >= stage.stop_before.load(Ordering::Acquire)
            {
                writeln!(writer, "{n}")?;
                let Some(next) = n.checked_add(step) else {
                    break;
                };
                n = next;
            }
            writer.flush()?;
        }
        _ => return Ok(None),
    }
    Ok(Some(0))
}
