use std::mem::size_of;
use winbelt_core::{Result, WinBeltError};
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_INFO, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, IDI_INFORMATION, LoadIconW, WINDOW_EX_STYLE, WINDOW_STYLE,
};
use windows::core::w;

/// Display a native Windows desktop toast notification without spawning PowerShell
/// or requiring UWP package registration.
pub fn send_notification(title: &str, body: &str) -> Result<()> {
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("WinBeltNotifyHost"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            None,
            None,
        )
        .map_err(|e| WinBeltError::Win32 {
            op: "CreateWindowExW",
            message: e.to_string(),
        })?;

        let icon = LoadIconW(None, IDI_INFORMATION).unwrap_or_default();

        let mut nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 0x5742, // "WB"
            uFlags: NIF_ICON | NIF_TIP | NIF_INFO,
            hIcon: icon,
            dwInfoFlags: NIIF_INFO,
            ..Default::default()
        };

        write_utf16_fixed(&mut nid.szTip, "WinBelt");
        write_utf16_fixed(&mut nid.szInfoTitle, title);
        write_utf16_fixed(&mut nid.szInfo, body);

        let added = Shell_NotifyIconW(NIM_ADD, &nid).as_bool();
        if added {
            // Brief yield so Windows Shell dispatches the toast into Action Center cleanly.
            std::thread::sleep(std::time::Duration::from_millis(250));
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        }
        let _ = DestroyWindow(hwnd);

        if added {
            Ok(())
        } else {
            Err(WinBeltError::Win32 {
                op: "Shell_NotifyIconW",
                message: "failed to post desktop notification".into(),
            })
        }
    }
}

fn write_utf16_fixed(dst: &mut [u16], src: &str) {
    let max = dst.len().saturating_sub(1);
    for (i, unit) in src.encode_utf16().take(max).enumerate() {
        dst[i] = unit;
    }
    if !dst.is_empty() {
        dst[dst.len() - 1] = 0;
    }
}
