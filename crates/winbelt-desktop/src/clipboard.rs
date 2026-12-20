use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use winbelt_core::{Result, WinBeltError};
use windows::Win32::Foundation::{HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::BITMAPINFOHEADER;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};

const CF_UNICODETEXT: u32 = 13;
const CF_DIB: u32 = 8;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClipboardImageInfo {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
}

pub fn get_text() -> Result<String> {
    unsafe {
        OpenClipboard(None).map_err(|e| WinBeltError::Win32 {
            op: "OpenClipboard",
            message: e.to_string(),
        })?;
        let handle = match GetClipboardData(CF_UNICODETEXT) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseClipboard();
                return Ok(String::new());
            }
        };
        let hglobal = HGLOBAL(handle.0);
        let ptr = GlobalLock(hglobal) as *const u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Ok(String::new());
        }
        let mut len = 0usize;
        while *ptr.add(len) != 0 {
            len += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(ptr, len));
        let _ = GlobalUnlock(hglobal);
        let _ = CloseClipboard();
        Ok(text.replace("\r\n", "\n"))
    }
}

pub fn set_text(text: &str) -> Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let bytes = wide.len() * 2;
    unsafe {
        OpenClipboard(None).map_err(|e| WinBeltError::Win32 {
            op: "OpenClipboard",
            message: e.to_string(),
        })?;
        let _ = EmptyClipboard();
        let hmem = GlobalAlloc(GMEM_MOVEABLE, bytes).map_err(|e| {
            let _ = CloseClipboard();
            WinBeltError::Win32 {
                op: "GlobalAlloc",
                message: e.to_string(),
            }
        })?;
        let ptr = GlobalLock(hmem) as *mut u16;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err(WinBeltError::Message("GlobalLock returned null".into()));
        }
        std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
        let _ = GlobalUnlock(hmem);
        if let Err(e) = SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hmem.0))) {
            let _ = CloseClipboard();
            return Err(WinBeltError::Win32 {
                op: "SetClipboardData",
                message: e.to_string(),
            });
        }
        let _ = CloseClipboard();
    }
    Ok(())
}

pub fn clear() -> Result<()> {
    unsafe {
        OpenClipboard(None).map_err(|e| WinBeltError::Win32 {
            op: "OpenClipboard",
            message: e.to_string(),
        })?;
        let _ = EmptyClipboard();
        let _ = CloseClipboard();
    }
    Ok(())
}

/// Save a clipboard bitmap (`CF_DIB`) directly to a PNG file.
pub fn save_image_png(output: &Path) -> Result<ClipboardImageInfo> {
    unsafe {
        OpenClipboard(None).map_err(|e| WinBeltError::Win32 {
            op: "OpenClipboard",
            message: e.to_string(),
        })?;
        let handle = match GetClipboardData(CF_DIB) {
            Ok(h) => h,
            Err(_) => {
                let _ = CloseClipboard();
                return Err(WinBeltError::Message(
                    "Clipboard does not currently contain an image (CF_DIB)".into(),
                ));
            }
        };
        let hglobal = HGLOBAL(handle.0);
        let ptr = GlobalLock(hglobal) as *const u8;
        if ptr.is_null() {
            let _ = CloseClipboard();
            return Err(WinBeltError::Message("GlobalLock failed for CF_DIB".into()));
        }

        let header = &*(ptr as *const BITMAPINFOHEADER);
        let width = header.biWidth.unsigned_abs();
        let top_down = header.biHeight < 0;
        let height = header.biHeight.unsigned_abs();
        let bpp = header.biBitCount;

        if width == 0 || height == 0 || (bpp != 24 && bpp != 32) {
            let _ = GlobalUnlock(hglobal);
            let _ = CloseClipboard();
            return Err(WinBeltError::Message(format!(
                "Unsupported clipboard DIB format: {width}x{height} @ {bpp}bpp"
            )));
        }

        let mut offset = header.biSize as usize;
        // BI_BITFIELDS (3) adds 12 bytes of channel masks after BITMAPINFOHEADER
        if header.biCompression == 3 && header.biSize == 40 {
            offset += 12;
        }
        let bytes_per_pixel = (bpp / 8) as usize;
        let stride = (width as usize * bytes_per_pixel).div_ceil(4) * 4;
        let pixels = ptr.add(offset);

        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        for y in 0..(height as usize) {
            let src_y = if top_down {
                y
            } else {
                (height as usize) - 1 - y
            };
            let row = std::slice::from_raw_parts(pixels.add(src_y * stride), stride);
            for x in 0..(width as usize) {
                let s = x * bytes_per_pixel;
                let d = (y * (width as usize) + x) * 4;
                rgba[d] = row[s + 2]; // R
                rgba[d + 1] = row[s + 1]; // G
                rgba[d + 2] = row[s]; // B
                rgba[d + 3] = if bytes_per_pixel == 4 {
                    let a = row[s + 3];
                    if a == 0 { 255 } else { a }
                } else {
                    255
                };
            }
        }

        let _ = GlobalUnlock(hglobal);
        let _ = CloseClipboard();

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
            .write_image_data(&rgba)
            .map_err(|e| WinBeltError::Message(format!("PNG encode error: {e}")))?;
        drop(writer);

        let bytes = std::fs::metadata(output).map(|m| m.len()).unwrap_or(0);
        Ok(ClipboardImageInfo {
            path: output.display().to_string(),
            width,
            height,
            bytes,
        })
    }
}
