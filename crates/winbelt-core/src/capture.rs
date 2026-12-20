//! Concurrent, bounded capture shared by shell and native Windows jobs.
use crate::encoding::decode_windows_bytes;
use std::fs::File;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
const CHUNK: usize = 32 * 1024;

pub struct Capture {
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub forwarded: usize,
}

fn reserve(remaining: &AtomicUsize, n: usize) -> usize {
    let mut old = remaining.load(Ordering::Relaxed);
    while let Err(actual) = remaining.compare_exchange_weak(
        old,
        old.saturating_sub(n),
        Ordering::Relaxed,
        Ordering::Relaxed,
    ) {
        old = actual;
    }
    old.min(n)
}

// Keep draining both streams even after their shared budget is spent. Otherwise
// a full stderr pipe can block an unrelated stdout consumer indefinitely.
pub fn drain(
    mut reader: File,
    remaining: &AtomicUsize,
    mut live: Option<&mut dyn Write>,
) -> io::Result<Capture> {
    let mut buf = [0; CHUNK];
    let mut bytes = Vec::new();
    let mut truncated = false;
    let mut forwarded = 0;
    let mut tail = Vec::new();
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let old = if live.is_some() {
            n
        } else {
            reserve(remaining, n)
        };
        let chunk = &buf[..old.min(n)];
        if let Some(dst) = live.as_mut() {
            if remaining.load(Ordering::Relaxed) == 0 {
                truncated = true;
                tail.clear();
                continue;
            }
            tail.extend_from_slice(chunk);
            let end = match std::str::from_utf8(&tail) {
                Err(e) if e.error_len().is_none() => e.valid_up_to(),
                _ => tail.len(),
            };
            if end > 0 {
                let text = decode_windows_bytes(&tail[..end]);
                let allowed = reserve(remaining, text.len());
                let written = text.floor_char_boundary(allowed);
                forwarded += allowed;
                truncated |= written < text.len();
                dst.write_all(&text.as_bytes()[..written])?;
                dst.flush()?;
                tail.drain(..end);
            }
        } else {
            bytes.extend_from_slice(chunk);
        }
        truncated |= old < n;
    }
    if !truncated
        && !tail.is_empty()
        && let Some(dst) = live
    {
        let text = decode_windows_bytes(&tail);
        let allowed = reserve(remaining, text.len());
        forwarded += allowed;
        truncated |= allowed < text.len();
        dst.write_all(&text.as_bytes()[..text.floor_char_boundary(allowed)])?;
        dst.flush()?;
    }
    Ok(Capture {
        bytes,
        truncated,
        forwarded,
    })
}

pub fn append(dest: &mut String, raw: &[u8], budget: &mut usize, truncated: &mut bool) {
    // Do not reinterpret a split UTF-8 suffix as a legacy Windows encoding.
    let raw = if *truncated
        && let Err(e) = std::str::from_utf8(raw)
        && e.error_len().is_none()
    {
        &raw[..e.valid_up_to()]
    } else {
        raw
    };
    let text = decode_windows_bytes(raw);
    let size = text.floor_char_boundary((*budget).min(text.len()));
    dest.push_str(&text[..size]);
    *budget -= size;
    *truncated |= size < text.len();
}
