use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use winbelt_core::process::list_processes;
use winbelt_core::{Result, WinBeltError};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, GetForegroundWindow, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, IsZoomed, MoveWindow,
    PostMessageW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SetForegroundWindow, ShowWindow, WM_CLOSE,
};
use windows::core::BOOL;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowInfo {
    pub hwnd: isize,
    pub hwnd_hex: String,
    pub title: String,
    pub class_name: String,
    pub pid: u32,
    pub process_name: String,
    pub visible: bool,
    pub minimized: bool,
    pub maximized: bool,
    pub active: bool,
    pub bounds: WindowBounds,
}

#[derive(Debug, Clone, Copy)]
pub enum WindowAction {
    Focus,
    Minimize,
    Maximize,
    Restore,
    Close,
    MoveResize { x: i32, y: i32, w: i32, h: i32 },
}

pub fn list_windows(include_invisible: bool) -> Result<Vec<WindowInfo>> {
    let proc_names: HashMap<u32, String> = list_processes()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.pid, p.name))
        .collect();

    let fg = unsafe { GetForegroundWindow() };

    struct EnumState<'a> {
        include_invisible: bool,
        fg: HWND,
        proc_names: &'a HashMap<u32, String>,
        out: Vec<WindowInfo>,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        unsafe {
            let state = &mut *(lparam.0 as *mut EnumState<'_>);
            let visible = IsWindowVisible(hwnd).as_bool();
            if !state.include_invisible && !visible {
                return BOOL(1);
            }
            let title_len = GetWindowTextLengthW(hwnd);
            if !state.include_invisible && title_len == 0 {
                return BOOL(1);
            }
            let mut title_buf = vec![0u16; (title_len as usize) + 1];
            let read_len = GetWindowTextW(hwnd, &mut title_buf);
            let title = String::from_utf16_lossy(&title_buf[..read_len as usize]);
            if !state.include_invisible && title.trim().is_empty() {
                return BOOL(1);
            }

            let mut class_buf = [0u16; 256];
            let class_len = GetClassNameW(hwnd, &mut class_buf);
            let class_name = String::from_utf16_lossy(&class_buf[..class_len as usize]);

            let mut pid: u32 = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));

            let mut rect = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rect);

            let raw = hwnd.0 as isize;
            state.out.push(WindowInfo {
                hwnd: raw,
                hwnd_hex: format!("0x{raw:X}"),
                title,
                class_name,
                pid,
                process_name: state
                    .proc_names
                    .get(&pid)
                    .cloned()
                    .unwrap_or_else(|| format!("pid-{pid}")),
                visible,
                minimized: IsIconic(hwnd).as_bool(),
                maximized: IsZoomed(hwnd).as_bool(),
                active: hwnd == state.fg,
                bounds: WindowBounds {
                    x: rect.left,
                    y: rect.top,
                    width: (rect.right - rect.left).max(0),
                    height: (rect.bottom - rect.top).max(0),
                },
            });
            BOOL(1)
        }
    }

    let mut state = EnumState {
        include_invisible,
        fg,
        proc_names: &proc_names,
        out: Vec::new(),
    };

    unsafe {
        let _ = EnumWindows(
            Some(enum_proc),
            LPARAM(&mut state as *mut EnumState<'_> as isize),
        );
    }

    Ok(state.out)
}

/// Find a window by HWND (`0x1234` or decimal), PID (`pid:1234`), or case-insensitive substring
/// of title or process name.
pub fn find_window(query: &str) -> Result<WindowInfo> {
    let q = query.trim();
    if q.is_empty() {
        return Err(WinBeltError::Message("Window query cannot be empty".into()));
    }

    let all = list_windows(false)?;

    // Exact HWND match
    if let Some(hex) = q.strip_prefix("0x").or_else(|| q.strip_prefix("0X")) {
        if let Ok(val) = isize::from_str_radix(hex, 16)
            && let Some(w) = all.iter().find(|w| w.hwnd == val)
        {
            return Ok(w.clone());
        }
    } else if let Ok(val) = q.parse::<isize>()
        && let Some(w) = all.iter().find(|w| w.hwnd == val)
    {
        return Ok(w.clone());
    }

    // PID match (`pid:1234`)
    if let Some(pid_str) = q.strip_prefix("pid:")
        && let Ok(pid) = pid_str.parse::<u32>()
        && let Some(w) = all.iter().find(|w| w.pid == pid)
    {
        return Ok(w.clone());
    }

    let ql = q.to_lowercase();
    // Prefer exact title match -> title contains -> process name contains
    if let Some(w) = all.iter().find(|w| w.title.to_lowercase() == ql) {
        return Ok(w.clone());
    }
    if let Some(w) = all.iter().find(|w| w.title.to_lowercase().contains(&ql)) {
        return Ok(w.clone());
    }
    if let Some(w) = all
        .iter()
        .find(|w| w.process_name.to_lowercase().contains(&ql))
    {
        return Ok(w.clone());
    }

    Err(WinBeltError::Message(format!(
        "No visible window matched query '{query}'"
    )))
}

pub fn apply_window_action(query: &str, action: WindowAction) -> Result<WindowInfo> {
    let info = find_window(query)?;
    let hwnd = HWND(info.hwnd as *mut _);
    unsafe {
        match action {
            WindowAction::Focus => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
            WindowAction::Minimize => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            WindowAction::Maximize => {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            WindowAction::Restore => {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            WindowAction::Close => {
                let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            WindowAction::MoveResize { x, y, w, h } => {
                let _ = MoveWindow(hwnd, x, y, w, h, true);
            }
        }
    }
    Ok(info)
}
