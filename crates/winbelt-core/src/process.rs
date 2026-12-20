use crate::{Result, WinBeltError};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::mem::size_of;
use std::net::{Ipv4Addr, Ipv6Addr};
use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, HANDLE};
use windows::Win32::NetworkManagement::IpHelper::{
    GetExtendedTcpTable, GetExtendedUdpTable, MIB_TCP6TABLE_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
    MIB_UDPTABLE_OWNER_PID, TCP_TABLE_OWNER_PID_ALL, UDP_TABLE_OWNER_PID,
};
use windows::Win32::Networking::WinSock::{AF_INET, AF_INET6};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    OpenProcess, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    QueryFullProcessImageNameW, TerminateProcess,
};
use windows::core::PWSTR;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortEntry {
    pub protocol: String,
    pub local_addr: String,
    pub local_port: u16,
    pub remote_addr: Option<String>,
    pub remote_port: Option<u16>,
    pub state: String,
    pub pid: u32,
    pub process_name: String,
    pub executable: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub executable: Option<String>,
}

/// Query full executable image path for a PID using `PROCESS_QUERY_LIMITED_INFORMATION`.
pub fn query_process_exe(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if ok && len > 0 {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

/// Snapshot all running Windows processes via Toolhelp32.
pub fn list_processes() -> Result<Vec<ProcessSnapshot>> {
    unsafe {
        let snap =
            CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).map_err(|e| WinBeltError::Win32 {
                op: "CreateToolhelp32Snapshot",
                message: e.to_string(),
            })?;

        struct HandleGuard(HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
        let _guard = HandleGuard(snap);

        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };

        let mut out = Vec::new();
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                out.push(ProcessSnapshot {
                    pid: entry.th32ProcessID,
                    parent_pid: entry.th32ParentProcessID,
                    name,
                    executable: None,
                });
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        Ok(out)
    }
}

/// Native Windows equivalent of `lsof -i`: enumerates TCP (IPv4 + IPv6) and UDP (IPv4)
/// endpoints directly via Win32 IP Helper API in ~1 millisecond.
pub fn list_ports(filter_port: Option<u16>, listening_only: bool) -> Result<Vec<PortEntry>> {
    let procs = list_processes().unwrap_or_default();
    let proc_names: HashMap<u32, String> = procs.into_iter().map(|p| (p.pid, p.name)).collect();

    let mut entries = Vec::new();
    collect_tcp_v4(&mut entries, &proc_names);
    collect_tcp_v6(&mut entries, &proc_names);
    collect_udp_v4(&mut entries, &proc_names);

    entries.retain(|e| {
        if let Some(port) = filter_port
            && e.local_port != port
        {
            return false;
        }
        !(listening_only && e.protocol.starts_with("TCP") && e.state != "LISTEN")
    });

    // Populate executable paths only for the surviving filtered entries for maximum speed.
    let mut exe_cache: HashMap<u32, Option<String>> = HashMap::new();
    for entry in &mut entries {
        let exe = exe_cache
            .entry(entry.pid)
            .or_insert_with(|| query_process_exe(entry.pid))
            .clone();
        entry.executable = exe;
    }

    entries.sort_by(|a, b| {
        a.local_port
            .cmp(&b.local_port)
            .then_with(|| a.protocol.cmp(&b.protocol))
            .then_with(|| a.pid.cmp(&b.pid))
    });

    Ok(entries)
}

fn collect_tcp_v4(out: &mut Vec<PortEntry>, proc_names: &HashMap<u32, String>) {
    unsafe {
        let mut size: u32 = 0;
        let res = GetExtendedTcpTable(
            None,
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if res != ERROR_INSUFFICIENT_BUFFER.0 && res != 0 {
            return;
        }
        let mut buf = vec![0u8; (size as usize).max(size_of::<MIB_TCPTABLE_OWNER_PID>())];
        let res = GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if res != 0 {
            return;
        }
        let table = &*(buf.as_ptr() as *const MIB_TCPTABLE_OWNER_PID);
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
        for row in rows {
            let local_ip = Ipv4Addr::from(u32::from_be(row.dwLocalAddr));
            let local_port = u16::from_be(row.dwLocalPort as u16);
            let remote_ip = Ipv4Addr::from(u32::from_be(row.dwRemoteAddr));
            let remote_port = u16::from_be(row.dwRemotePort as u16);
            let pid = row.dwOwningPid;
            out.push(PortEntry {
                protocol: "TCP".to_owned(),
                local_addr: local_ip.to_string(),
                local_port,
                remote_addr: Some(remote_ip.to_string()),
                remote_port: Some(remote_port),
                state: tcp_state_name(row.dwState).to_owned(),
                pid,
                process_name: proc_names
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| format!("pid-{pid}")),
                executable: None,
            });
        }
    }
}

fn collect_tcp_v6(out: &mut Vec<PortEntry>, proc_names: &HashMap<u32, String>) {
    unsafe {
        let mut size: u32 = 0;
        let res = GetExtendedTcpTable(
            None,
            &mut size,
            false,
            AF_INET6.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if res != ERROR_INSUFFICIENT_BUFFER.0 && res != 0 {
            return;
        }
        let mut buf = vec![0u8; (size as usize).max(size_of::<MIB_TCP6TABLE_OWNER_PID>())];
        let res = GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            AF_INET6.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        );
        if res != 0 {
            return;
        }
        let table = &*(buf.as_ptr() as *const MIB_TCP6TABLE_OWNER_PID);
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
        for row in rows {
            let local_ip = Ipv6Addr::from(row.ucLocalAddr);
            let local_port = u16::from_be(row.dwLocalPort as u16);
            let remote_ip = Ipv6Addr::from(row.ucRemoteAddr);
            let remote_port = u16::from_be(row.dwRemotePort as u16);
            let pid = row.dwOwningPid;
            out.push(PortEntry {
                protocol: "TCP6".to_owned(),
                local_addr: format!("[{local_ip}]"),
                local_port,
                remote_addr: Some(format!("[{remote_ip}]")),
                remote_port: Some(remote_port),
                state: tcp_state_name(row.dwState).to_owned(),
                pid,
                process_name: proc_names
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| format!("pid-{pid}")),
                executable: None,
            });
        }
    }
}

fn collect_udp_v4(out: &mut Vec<PortEntry>, proc_names: &HashMap<u32, String>) {
    unsafe {
        let mut size: u32 = 0;
        let res = GetExtendedUdpTable(
            None,
            &mut size,
            false,
            AF_INET.0 as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if res != ERROR_INSUFFICIENT_BUFFER.0 && res != 0 {
            return;
        }
        let mut buf = vec![0u8; (size as usize).max(size_of::<MIB_UDPTABLE_OWNER_PID>())];
        let res = GetExtendedUdpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            AF_INET.0 as u32,
            UDP_TABLE_OWNER_PID,
            0,
        );
        if res != 0 {
            return;
        }
        let table = &*(buf.as_ptr() as *const MIB_UDPTABLE_OWNER_PID);
        let rows = std::slice::from_raw_parts(table.table.as_ptr(), table.dwNumEntries as usize);
        for row in rows {
            let local_ip = Ipv4Addr::from(u32::from_be(row.dwLocalAddr));
            let local_port = u16::from_be(row.dwLocalPort as u16);
            let pid = row.dwOwningPid;
            out.push(PortEntry {
                protocol: "UDP".to_owned(),
                local_addr: local_ip.to_string(),
                local_port,
                remote_addr: None,
                remote_port: None,
                state: "BOUND".to_owned(),
                pid,
                process_name: proc_names
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| format!("pid-{pid}")),
                executable: None,
            });
        }
    }
}

fn tcp_state_name(state: u32) -> &'static str {
    match state {
        1 => "CLOSED",
        2 => "LISTEN",
        3 => "SYN_SENT",
        4 => "SYN_RCVD",
        5 => "ESTABLISHED",
        6 => "FIN_WAIT1",
        7 => "FIN_WAIT2",
        8 => "CLOSE_WAIT",
        9 => "CLOSING",
        10 => "LAST_ACK",
        11 => "TIME_WAIT",
        12 => "DELETE_TCB",
        _ => "UNKNOWN",
    }
}

/// Kill `root_pid` and all of its descendant processes (children first, then root).
/// Returns the list of PIDs successfully terminated.
pub fn kill_process_tree(root_pid: u32) -> Result<Vec<u32>> {
    let my_pid = std::process::id();
    if root_pid == 0 || root_pid == 4 || root_pid == my_pid {
        return Err(WinBeltError::Message(format!(
            "Refusing to terminate protected or current PID {root_pid}"
        )));
    }

    let procs = list_processes()?;
    let mut children_map: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in procs {
        children_map.entry(p.parent_pid).or_default().push(p.pid);
    }

    // Post-order traversal so children die before parents
    let mut order = Vec::new();
    let mut visited = HashSet::new();
    fn dfs(pid: u32, map: &HashMap<u32, Vec<u32>>, visited: &mut HashSet<u32>, out: &mut Vec<u32>) {
        if !visited.insert(pid) {
            return;
        }
        if let Some(kids) = map.get(&pid) {
            for &kid in kids {
                dfs(kid, map, visited, out);
            }
        }
        out.push(pid);
    }
    dfs(root_pid, &children_map, &mut visited, &mut order);

    let mut killed = Vec::new();
    let mut last_err = None;
    for pid in order {
        if pid == my_pid {
            continue;
        }
        unsafe {
            match OpenProcess(PROCESS_TERMINATE, false, pid) {
                Ok(h) => {
                    let ok = TerminateProcess(h, 1).is_ok();
                    let _ = CloseHandle(h);
                    if ok {
                        killed.push(pid);
                    }
                }
                Err(e) => {
                    if pid == root_pid {
                        last_err = Some(e.to_string());
                    }
                }
            }
        }
    }

    if killed.is_empty()
        && let Some(reason) = last_err
    {
        return Err(WinBeltError::ProcessAccess {
            pid: root_pid,
            reason,
        });
    }
    Ok(killed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enumerates_processes_and_ports() {
        let procs = list_processes().expect("list_processes");
        assert!(procs.iter().any(|p| p.pid == std::process::id()));
        let ports = list_ports(None, false).expect("list_ports");
        // Any running Windows system has at least one listening/bound socket
        assert!(!ports.is_empty());
    }
}
