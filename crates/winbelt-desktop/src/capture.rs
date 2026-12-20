use crate::windows_ctl::find_window;
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use std::mem::size_of;
use std::path::Path;
use winbelt_core::{Result, WinBeltError};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC, GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};
use windows::Win32::Storage::Xps::{PRINT_WINDOW_FLAGS, PrintWindow};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, GetWindowRect, SM_CXSCREEN, SM_CYSCREEN,
};

const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaptureInfo {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub target: String,
}

/// Capture a specific window (even when partially obscured in the background!) using
/// Win32 `PrintWindow(PW_RENDERFULLCONTENT)` with GDI `BitBlt` fallback.
pub fn capture_window_png(query: &str, output: &Path) -> Result<CaptureInfo> {
    let win = find_window(query)?;
    let hwnd = HWND(win.hwnd as *mut _);
    unsafe {
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).map_err(|e| WinBeltError::Win32 {
            op: "GetWindowRect",
            message: e.to_string(),
        })?;
        let width = (rect.right - rect.left).max(1) as u32;
        let height = (rect.bottom - rect.top).max(1) as u32;

        let hdc_screen = GetDC(None);
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbm = CreateCompatibleBitmap(hdc_screen, width as i32, height as i32);
        let old_obj = SelectObject(hdc_mem, hbm.into());

        // Try PW_RENDERFULLCONTENT (captures DWM/DirectComposition/Electron/Chromium cleanly!)
        let printed =
            PrintWindow(hwnd, hdc_mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT)).as_bool();
        if !printed {
            let _ = BitBlt(
                hdc_mem,
                0,
                0,
                width as i32,
                height as i32,
                Some(hdc_screen),
                rect.left,
                rect.top,
                SRCCOPY,
            );
        }

        let rgba = extract_rgba_from_bitmap(hdc_mem, hbm, width, height)?;

        SelectObject(hdc_mem, old_obj);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(None, hdc_screen);

        write_png(output, width, height, &rgba)?;
        let bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        Ok(CaptureInfo {
            path: output.display().to_string(),
            width,
            height,
            bytes,
            target: format!("{} ({})", win.title, win.hwnd_hex),
        })
    }
}

/// Capture the primary monitor desktop to PNG via GDI `BitBlt`.
pub fn capture_screen_png(output: &Path) -> Result<CaptureInfo> {
    unsafe {
        let width = GetSystemMetrics(SM_CXSCREEN).max(1) as u32;
        let height = GetSystemMetrics(SM_CYSCREEN).max(1) as u32;

        let hdc_screen = GetDC(None);
        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        let hbm = CreateCompatibleBitmap(hdc_screen, width as i32, height as i32);
        let old_obj = SelectObject(hdc_mem, hbm.into());

        BitBlt(
            hdc_mem,
            0,
            0,
            width as i32,
            height as i32,
            Some(hdc_screen),
            0,
            0,
            SRCCOPY,
        )
        .map_err(|e| WinBeltError::Win32 {
            op: "BitBlt",
            message: e.to_string(),
        })?;

        let rgba = extract_rgba_from_bitmap(hdc_mem, hbm, width, height)?;

        SelectObject(hdc_mem, old_obj);
        let _ = DeleteObject(hbm.into());
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(None, hdc_screen);

        write_png(output, width, height, &rgba)?;
        let bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        Ok(CaptureInfo {
            path: output.display().to_string(),
            width,
            height,
            bytes,
            target: "primary-screen".to_owned(),
        })
    }
}

unsafe fn extract_rgba_from_bitmap(
    hdc: windows::Win32::Graphics::Gdi::HDC,
    hbm: windows::Win32::Graphics::Gdi::HBITMAP,
    width: u32,
    height: u32,
) -> Result<Vec<u8>> {
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            biHeight: -(height as i32), // top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bgra = vec![0u8; (width as usize) * (height as usize) * 4];
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbm,
            0,
            height,
            Some(bgra.as_mut_ptr() as *mut _),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return Err(WinBeltError::Win32 {
            op: "GetDIBits",
            message: "returned 0 scanlines".into(),
        });
    }

    // Convert BGRA -> opaque RGBA
    for chunk in bgra.as_chunks_mut::<4>().0 {
        chunk.swap(0, 2);
        chunk[3] = 255;
    }
    Ok(bgra)
}

fn write_png(output: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<()> {
    if let Some(parent) = output.parent()
        && !parent.as_os_str().is_empty()
    {
        let _ = std::fs::create_dir_all(parent);
    }
    let file = File::create(output)?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|e| WinBeltError::Message(format!("PNG header error: {e}")))?;
    writer
        .write_image_data(rgba)
        .map_err(|e| WinBeltError::Message(format!("PNG write error: {e}")))?;
    Ok(())
}
