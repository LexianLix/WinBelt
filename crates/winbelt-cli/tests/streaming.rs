use serde_json::Value;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_winbelt"))
}

fn run(script: &str, limit: usize) -> Value {
    let out = cli()
        .args([
            "exec",
            "--json",
            "--timeout",
            "8000",
            "--max-output-bytes",
            &limit.to_string(),
            script,
        ])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{out:?}"));
    assert!(out.status.success(), "{v}");
    assert_eq!(v["timed_out"], false);
    v
}

#[test]
fn terminal_and_mixed_stages_forward_before_producer_exits() {
    // The producer cannot exit until this test acknowledges its first line.
    let dir = std::env::temp_dir().join(format!("wb-live-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let mut child=cli().current_dir(&dir).args(["exec","--timeout","6000",
        r#"python -u -c "import time,pathlib;print('ready');next(i for i in range(300) if pathlib.Path('ack').exists() or time.sleep(.01));print('done')" | cat | grep -n 'ready|done' | tr a-z A-Z"#])
        .stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    std::fs::write(dir.join("ack"), "").unwrap();
    let rest = reader.lines().collect::<Result<Vec<_>, _>>().unwrap();
    let out = child.wait_with_output().unwrap();
    std::fs::remove_dir_all(dir).unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(first.trim(), "1:READY");
    assert_eq!(rest, ["2:DONE"]);
}

#[test]
fn blocked_reader_applies_backpressure_and_does_not_lose_bytes() {
    // A full 16 MiB write must not finish while the reader withholds reads.
    let dir = std::env::temp_dir().join(format!("wb-pressure-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let out=cli().current_dir(&dir).args(["exec","--json","--timeout","10000",
        r#"python -u -c "import sys,pathlib;pathlib.Path('started').touch();[sys.stdout.buffer.write(b'x'*65536) for i in range(256)];pathlib.Path('finished').touch()" | python -c "import sys,time,pathlib;next(i for i in range(300) if pathlib.Path('started').exists() or time.sleep(.01));time.sleep(.25);print(pathlib.Path('finished').exists(),len(sys.stdin.buffer.read()))""#])
        .output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(dir.join("finished").exists(), "{v}");
    std::fs::remove_dir_all(dir).unwrap();
    assert!(out.status.success(), "{v}");
    assert_eq!(v["stdout"], "False 16777216\n");
}

#[test]
fn head_stops_a_sleeping_producer_and_closes_infinite_input() {
    let v = run(
        r#"python -u -c "import time;print('first');time.sleep(30)" | cat | head -n 1"#,
        64,
    );
    assert_eq!(v["stdout"], "first\n");
    let v = run("seq 1 999999999 | head -n 3 | wc -l", 8);
    assert_eq!(v["stdout"], "3\n");
}

#[test]
fn output_limit_is_shared_across_streams_and_chains() {
    let v = run(
        r#"echo -n ab; python -c "import sys;sys.stderr.write('E'*2000000);sys.stdout.write('O'*2000000)" && echo ok"#,
        1024,
    );
    assert_eq!(v["output_truncated"], true);
    assert_eq!(
        v["stdout"].as_str().unwrap().len() + v["stderr"].as_str().unwrap().len(),
        1024
    );
    assert!(v["stdout"].as_str().unwrap().starts_with("ab"));
    let v = run("echo -n abc", 3);
    assert_eq!(v["output_truncated"], false);
    assert_eq!(v["stdout"], "abc");
    let v = run("echo skipped", 0);
    assert_eq!(v["output_truncated"], true);
    assert_eq!(v["stdout"], "");
    let v = run("echo -n 中文", 4);
    assert_eq!(v["stdout"], "中");
    assert_eq!(v["output_truncated"], true);
}

#[test]
fn intermediate_and_file_bytes_bypass_capture_limit() {
    let dir = std::env::temp_dir().join(format!("wb-stream-file-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let out=cli().current_dir(&dir).args(["exec","--json","--max-output-bytes","12","--timeout","10000",
        r#"python -c "import sys;sys.stdout.buffer.write(bytes(range(256))*65536)" | cat > raw && cat raw | wc -c"#])
        .output().unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success(), "{v}");
    assert_eq!(v["stdout"], "16777216\n");
    assert_eq!(v["output_truncated"], false);
    assert_eq!(std::fs::metadata(dir.join("raw")).unwrap().len(), 16777216);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn timeout_unblocks_a_full_pipe() {
    let out = cli()
        .args([
            "exec",
            "--json",
            "--timeout",
            "500",
            "seq 999999999 | sleep 30",
        ])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(124));
    assert_eq!(v["timed_out"], true);
    assert!(v["duration_ms"].as_u64().unwrap() < 5000);
}

#[test]
fn mcp_output_budget_is_forwarded() {
    let mut child = cli()
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = serde_json::json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"winbelt_exec","arguments":{"command":"echo abcdef","max_output_bytes":3}}});
    writeln!(child.stdin.take().unwrap(), "{request}").unwrap();
    let result: Value = serde_json::from_slice(&child.wait_with_output().unwrap().stdout).unwrap();
    let text = result["result"]["content"][0]["text"].as_str().unwrap();
    let response: Value = serde_json::from_str(text).unwrap();
    assert_eq!(response["stdout"], "abc");
    assert_eq!(response["output_truncated"], true);
}

#[test]
fn sandbox_modes_share_the_capture_limit() {
    let dir = std::env::temp_dir().join(format!("wb-capture-box-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for mode in ["shell", "--direct", "--kernel"] {
        let mut command = cli();
        command
            .args([
                "box",
                "--json",
                "--max-output-bytes",
                "4",
                "--no-audit",
                "-w",
            ])
            .arg(&dir);
        if mode != "shell" {
            command.arg(mode);
        }
        if mode == "--direct" {
            command.args(["cmd.exe", "/D", "/C", "echo", "abcdef"]);
        } else {
            command.arg("echo abcdef");
        }
        let out = command.output().unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{mode}: {v}");
        assert_eq!(v["output_truncated"], true, "{mode}: {v}");
        assert_eq!(v["stdout"], "abcd", "{mode}: {v}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn buffered_transforms_reject_oversize_input_instead_of_returning_partial_data() {
    let out = cli()
        .args([
            "exec",
            "--json",
            "--timeout",
            "8000",
            r#"python -c "import sys;sys.stdout.write('z'*9000000)" | sort"#,
        ])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(v["timed_out"], false);
    assert_eq!(v["stdout"], "");
    assert!(v["stderr"].as_str().unwrap().contains("8 MiB"));
}
