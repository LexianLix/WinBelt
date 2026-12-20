use serde_json::Value;
use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::process::{Command, Stdio};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_winbelt")
}

#[test]
fn e2e_posix_exec_utf8_and_pipes() {
    let out = Command::new(bin())
        .args([
            "exec",
            "--json",
            r#"MSG="你好 WinBelt" echo "$MSG" | grep -i winbelt && echo "ok" 2>/dev/null"#,
        ])
        .output()
        .expect("run winbelt exec");

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: Value = serde_json::from_slice(&out.stdout).expect("valid json");
    assert_eq!(v["exit_code"], 0);
    assert_eq!(v["stdout"], "你好 WinBelt\nok\n");
}

#[test]
fn e2e_lock_detector_finds_active_file_lock() {
    let dir = std::env::temp_dir().join(format!("winbelt_e2e_lock_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let file_path = dir.join("busy.dat");

    let mut f = OpenOptions::new()
        .create(true)
        .truncate(true)
        .write(true)
        .share_mode(0)
        .open(&file_path)
        .unwrap();
    writeln!(f, "held").unwrap();

    let out = Command::new(bin())
        .args(["lock", "--json", file_path.to_str().unwrap()])
        .output()
        .expect("run winbelt lock");

    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).expect("valid json");
    assert_eq!(v["locked"], true);
    let holders = v["holders"].as_array().unwrap();
    assert!(
        holders
            .iter()
            .any(|h| h["pid"].as_u64() == Some(std::process::id() as u64)),
        "expected self pid in lock holders: {v}"
    );

    drop(f);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_sandbox_audit_and_ro_guard() {
    let dir = std::env::temp_dir().join(format!("winbelt_e2e_box_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Write inside sandbox and verify audit records the created file
    let out = Command::new(bin())
        .args([
            "box",
            "--json",
            "-w",
            dir.to_str().unwrap(),
            "echo sandboxed > artifact.txt",
        ])
        .output()
        .expect("run winbelt box");
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["exit_code"], 0);
    let created = v["audit"]["created"].as_array().unwrap();
    assert!(created.iter().any(|x| x == "artifact.txt"));

    // Read-only mode blocks write
    let ro = Command::new(bin())
        .args([
            "box",
            "--json",
            "--ro",
            "-w",
            dir.to_str().unwrap(),
            "touch blocked.txt",
        ])
        .output()
        .expect("run winbelt box --ro");
    assert!(!ro.status.success());

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn e2e_doctor_and_windows_list() {
    let doc = Command::new(bin())
        .args(["doctor", "--json"])
        .output()
        .expect("run winbelt doctor");
    let v: Value = serde_json::from_slice(&doc.stdout).expect("doctor json");
    assert!(v["checks"].as_array().unwrap().len() >= 4);

    let wins = Command::new(bin())
        .args(["ctl", "windows", "--json"])
        .output()
        .expect("run winbelt ctl windows");
    assert!(wins.status.success());
    let list: Value = serde_json::from_slice(&wins.stdout).expect("windows json");
    assert!(list.is_array());
}

#[test]
fn e2e_mcp_stdio_protocol_handshake_and_tool_call() {
    let mut child = Command::new(bin())
        .arg("mcp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn winbelt mcp");

    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2024-11-05","capabilities":{{}},"clientInfo":{{"name":"test","version":"0.1"}}}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{{}}}}"#
        )
        .unwrap();
        writeln!(
            stdin,
            r#"{{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{{"name":"winbelt_exec","arguments":{{"command":"echo mcp-live-ok | tr a-z A-Z"}}}}}}"#
        )
        .unwrap();
    }

    let out = child.wait_with_output().expect("wait winbelt mcp");
    assert!(out.status.success());
    let text = String::from_utf8(out.stdout).unwrap();
    let responses: Vec<Value> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).expect("valid jsonrpc line"))
        .collect();

    assert_eq!(responses.len(), 3);
    assert_eq!(responses[0]["result"]["serverInfo"]["name"], "winbelt");
    let tools = responses[1]["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 18);
    assert_eq!(responses[2]["result"]["isError"], false);
    let call_text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(call_text.contains("MCP-LIVE-OK"), "got: {call_text}");
}

#[test]
fn e2e_kernel_appcontainer_isolates_workspace() {
    let base = std::env::temp_dir().join(format!("winbelt_e2e_ac_{}", std::process::id()));
    let ws = base.join("ws");
    let outside = base.join("secret_zone");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let secret = outside.join("secret.txt");
    std::fs::write(&secret, "KERNEL_BLOCKED_SECRET").unwrap();

    // Workspace write inside AppContainer succeeds
    let ok = Command::new(bin())
        .args([
            "box",
            "--json",
            "--kernel",
            "--no-net",
            "-w",
            ws.to_str().unwrap(),
            "echo kernel-ok > proof.txt",
        ])
        .output()
        .expect("run winbelt box --kernel");
    assert!(
        ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let v: Value = serde_json::from_slice(&ok.stdout).unwrap();
    assert!(
        v["isolation_mode"]
            .as_str()
            .unwrap()
            .contains("appcontainer-kernel")
    );
    assert!(ws.join("proof.txt").is_file());

    // Reading secret outside workspace is blocked by Windows kernel
    let blocked = Command::new(bin())
        .args([
            "box",
            "--json",
            "--kernel",
            "--no-net",
            "-w",
            ws.to_str().unwrap(),
            &format!("type \"{}\"", secret.display()),
        ])
        .output()
        .expect("run winbelt box --kernel outside read");
    assert!(!blocked.status.success());
    let bv: Value = serde_json::from_slice(&blocked.stdout).unwrap();
    assert!(
        !bv["stdout"]
            .as_str()
            .unwrap()
            .contains("KERNEL_BLOCKED_SECRET")
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn e2e_conpty_bg_lifecycle_and_port_readiness() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let session_name = format!("e2e-http-{}", std::process::id());
    let start = Command::new(bin())
        .args([
            "bg",
            "start",
            "--json",
            "--name",
            &session_name,
            "--wait-port",
            &port.to_string(),
            "--wait-timeout",
            "10000",
            "--",
            "python",
            // Bind a real listener without HTTPServer's host-name/DNS lookup.
            "-u",
            "-c",
            "import socket,sys,time; s=socket.socket(); s.bind(('127.0.0.1',int(sys.argv[1]))); s.listen(); print('listening'); time.sleep(60)",
            &port.to_string(),
        ])
        .output()
        .expect("run winbelt bg start");

    assert!(
        start.status.success(),
        "bg start failed: stdout={} stderr={}",
        String::from_utf8_lossy(&start.stdout),
        String::from_utf8_lossy(&start.stderr)
    );
    let sv: Value = serde_json::from_slice(&start.stdout).expect("bg start json");
    assert_eq!(sv["ready"], true);
    assert_eq!(sv["alive"], true);

    let logs = Command::new(bin())
        .args(["bg", "logs", "--json", &session_name])
        .output()
        .expect("run winbelt bg logs");
    assert!(logs.status.success());
    let lv: Value = serde_json::from_slice(&logs.stdout).expect("bg logs json");
    assert_eq!(lv["alive"], true);

    let stop = Command::new(bin())
        .args(["bg", "stop", "--json", &session_name])
        .output()
        .expect("run winbelt bg stop");
    assert!(stop.status.success());

    std::thread::sleep(std::time::Duration::from_millis(250));
    let ports = Command::new(bin())
        .args(["ports", "--json", &port.to_string()])
        .output()
        .expect("check freed port");
    let pv: Value = serde_json::from_slice(&ports.stdout).unwrap();
    assert!(
        pv["entries"].as_array().unwrap().is_empty(),
        "port {port} still occupied after bg stop: {pv}"
    );
}

#[test]
fn e2e_shell_jq_diff_and_setup_dry_run() {
    let out = Command::new(bin())
        .args([
            "exec",
            "--json",
            r#"echo '{"project":"WinBelt","v":2}' | jq -r '.project'"#,
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stdout"], "WinBelt\n");

    let setup = Command::new(bin())
        .args(["setup", "--apply", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(setup.status.success());
    let sv: Value = serde_json::from_slice(&setup.stdout).unwrap();
    assert!(sv["client_actions"].is_array());
}

#[test]
fn e2e_conpty_bidirectional_send_and_hook_guard_and_rollback() {
    // 1. Bidirectional ConPTY `bg send`: run interactive Python echo loop, send input via Named Pipe, verify output!
    let sess = format!("e2e-repl-{}", std::process::id());
    let start = Command::new(bin())
        .args([
            "bg",
            "start",
            "--json",
            "--name",
            &sess,
            "--wait-regex",
            "READY_FOR_INPUT",
            "--wait-timeout",
            "8000",
            "--",
            "python",
            "-u",
            "-c",
            "print('READY_FOR_INPUT', flush=True); line=input(); print('ECHOED:' + line.upper(), flush=True)",
        ])
        .output()
        .expect("start interactive python conpty");
    assert!(
        start.status.success(),
        "bg start failed: {} {}",
        String::from_utf8_lossy(&start.stdout),
        String::from_utf8_lossy(&start.stderr)
    );

    let send = Command::new(bin())
        .args(["bg", "send", "--json", "--enter", &sess, "winbelt_pipe_ok"])
        .output()
        .expect("bg send");
    assert!(
        send.status.success(),
        "bg send failed: {}",
        String::from_utf8_lossy(&send.stderr)
    );

    std::thread::sleep(std::time::Duration::from_millis(350));
    let logs = Command::new(bin())
        .args(["bg", "logs", "--json", &sess])
        .output()
        .unwrap();
    let lv: Value = serde_json::from_slice(&logs.stdout).unwrap();
    assert!(
        lv["content"]
            .as_str()
            .unwrap()
            .contains("ECHOED:WINBELT_PIPE_OK"),
        "expected echoed output from ConPTY named pipe, got: {lv}"
    );
    let _ = Command::new(bin()).args(["bg", "stop", &sess]).output();

    // 2. Claude Hook `pre-tool` blocks ~/.ssh
    let mut hook_child = Command::new(bin())
        .args(["hook", "pre-tool"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        hook_child.stdin.as_mut().unwrap(),
        r#"{{"tool_name":"Bash","tool_input":{{"command":"cat ~/.ssh/id_rsa"}}}}"#
    )
    .unwrap();
    let hook_out = hook_child.wait_with_output().unwrap();
    let hv: Value = serde_json::from_slice(&hook_out.stdout).unwrap();
    assert_eq!(hv["hookSpecificOutput"]["permissionDecision"], "deny");

    // 3. Sandbox `--snapshot` + `winbelt rollback`
    let dir = std::env::temp_dir().join(format!("winbelt_e2e_rb_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("app.txt"), "ORIGINAL").unwrap();

    let bx = Command::new(bin())
        .args([
            "box",
            "--json",
            "--snapshot",
            "-w",
            dir.to_str().unwrap(),
            "echo CORRUPTED > app.txt && echo JUNK > extra.txt",
        ])
        .output()
        .unwrap();
    assert!(bx.status.success());
    let bv: Value = serde_json::from_slice(&bx.stdout).unwrap();
    let snap_id = bv["snapshot_id"].as_str().unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join("app.txt")).unwrap().trim(),
        "CORRUPTED"
    );
    assert!(dir.join("extra.txt").exists());

    let rb = Command::new(bin())
        .args(["rollback", "--json", snap_id])
        .output()
        .unwrap();
    assert!(rb.status.success());
    assert_eq!(
        std::fs::read_to_string(dir.join("app.txt")).unwrap(),
        "ORIGINAL"
    );
    assert!(!dir.join("extra.txt").exists());

    let _ = std::fs::remove_dir_all(&dir);
}
#[test]
fn rollback_cli_stays_in_current_workspace_and_previews_changes() {
    use std::fs;
    let root = std::env::temp_dir().join(format!("winbelt-e2e-rollback-{}", std::process::id()));
    fs::create_dir(&root).unwrap();
    for (id, timestamp) in [("first", 1), ("second", 2)] {
        let ws = root.join(id);
        fs::create_dir(&ws).unwrap();
        fs::write(ws.join("extra"), "keep until rollback").unwrap();
        let backup = root.join("winbelt/snapshots").join(id);
        fs::create_dir_all(backup.join("files")).unwrap();
        fs::write(backup.join("files/original"), "old").unwrap();
        let manifest = serde_json::json!({
            "id": id, "workspace": winbelt_core::path::strip_verbatim_prefix(&fs::canonicalize(&ws).unwrap()),
            "created_epoch": timestamp, "file_count": 1, "total_bytes": 3,
            "complete": true, "files": ["original"]
        });
        fs::write(backup.join("manifest.json"), manifest.to_string()).unwrap();
    }
    let run = |args: &[&str]| {
        Command::new(bin())
            .current_dir(root.join("first"))
            .env("LOCALAPPDATA", &root)
            .arg("rollback")
            .args(args)
            .output()
            .unwrap()
    };
    let preview = run(&["--dry-run", "--json"]);
    assert!(preview.status.success(), "{:?}", preview);
    let json: Value = serde_json::from_slice(&preview.stdout).unwrap();
    assert_eq!(json["snapshot_id"], "first");
    assert_eq!(json["dry_run"], true);
    assert_eq!(json["removed_new_files"], 1);
    assert!(root.join("first/extra").exists());
    assert!(!root.join("first/original").exists());
    assert!(run(&[]).status.success());
    assert_eq!(
        fs::read_to_string(root.join("first/original")).unwrap(),
        "old"
    );
    assert!(!root.join("first/extra").exists());
    assert!(root.join("second/extra").exists());
    assert!(!root.join("second/original").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn shared_deadline_covers_pipelines_and_xargs() {
    for command in [
        r#"python -c "import time; time.sleep(.65)" | python -c "import time; time.sleep(.65)""#,
        r#"echo a b | xargs -n 1 python -c "import time; time.sleep(.65)""#,
    ] {
        let out = Command::new(bin())
            .args(["exec", "--json", "--timeout", "1000", command])
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(124), "{v}");
        assert_eq!(v["timed_out"], true);
        assert_eq!(v["exit_code"], 124);
    }
}

#[test]
fn invalid_input_and_runtime_errors_use_json() {
    for (args, code) in [
        (
            vec!["exec", "--json", "--timeout", "oops", "echo ok"],
            "INVALID_ARGUMENT",
        ),
        (vec!["exec", "--json", "echo 'unclosed"], "RUNTIME_ERROR"),
        (
            vec!["rollback", "--json", "nonexistent-fixture-snapshot"],
            "RUNTIME_ERROR",
        ),
    ] {
        let out = Command::new(bin()).args(args).output().unwrap();
        assert!(!out.status.success(), "{out:?}");
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["error_code"], code);
        assert_eq!(v["exit_code"], out.status.code().unwrap());
        assert!(!v["stderr"].as_str().unwrap().is_empty());
    }
}

#[test]
fn redirects_fail_before_command_and_respect_shell_fallback() {
    let dir = std::env::temp_dir().join(format!("wb-redirect-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    for redirect in ["< missing", "> absent/out"] {
        let out = Command::new(bin())
            .current_dir(&dir)
            .args([
                "exec",
                "--json",
                &format!("touch ran {redirect} || echo fallback"),
            ])
            .output()
            .unwrap();
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(out.status.success(), "{v}");
        assert_eq!(v["stdout"], "fallback\n");
        assert!(v["stderr"].as_str().unwrap().contains("redirect"));
        assert!(!dir.join("ran").exists());
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn external_pipeline_preserves_binary_and_redirect_order() {
    let dir = std::env::temp_dir().join(format!("wb-binary-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let bytes: Vec<u8> = (0..=255).collect();
    std::fs::write(dir.join("input.bin"), &bytes).unwrap();
    let copy = r#"python -c "import sys;sys.stdout.buffer.write(sys.stdin.buffer.read())""#;
    let out = Command::new(bin())
        .current_dir(&dir)
        .args([
            "exec",
            "--json",
            &format!("{copy} < input.bin | {copy} > output.bin"),
        ])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(std::fs::read(dir.join("output.bin")).unwrap(), bytes);
    let out = Command::new(bin())
        .current_dir(&dir)
        .args(["exec", "--json", "no_such_winbelt_command > log 2>&1"])
        .output()
        .unwrap();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["stdout"], "");
    assert_eq!(v["stderr"], "");
    assert!(
        std::fs::read_to_string(dir.join("log"))
            .unwrap()
            .contains("command not found")
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn unrelated_listener_does_not_signal_bg_ready() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let name = format!("wb-not-ready-{}", std::process::id());
    let out = Command::new(bin())
        .args([
            "bg",
            "start",
            "--json",
            "--name",
            &name,
            "--wait-port",
            &port,
            "--wait-timeout",
            "1200",
            "--",
            "python",
            "-c",
            "import time;time.sleep(10)",
        ])
        .output()
        .unwrap();
    let _ = Command::new(bin()).args(["bg", "stop", &name]).output();
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!out.status.success(), "{v}");
    assert_eq!(v["ready"], false);
    assert!(
        v["readiness_error"].as_str().unwrap().contains("TCP port"),
        "{v}"
    );
}
