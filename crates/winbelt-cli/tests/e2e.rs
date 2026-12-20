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
    assert_eq!(tools.len(), 14);
    assert_eq!(responses[2]["result"]["isError"], false);
    let call_text = responses[2]["result"]["content"][0]["text"]
        .as_str()
        .unwrap();
    assert!(call_text.contains("MCP-LIVE-OK"), "got: {call_text}");
}
