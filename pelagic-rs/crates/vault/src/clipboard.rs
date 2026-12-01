//! Copying a saved password: put it on the clipboard (kept out of Windows clipboard history and cloud sync) and
//! clear it after a while unless something else was copied meanwhile. Like the Python passwords page's "Copy
//! password" (30 s).

use std::time::Duration;

/// Copies `text` and clears it again after `clear_after` if it is still what's on the clipboard. Returns at once
/// (the clearing runs on its own thread). Err is a short reason.
pub fn copy_secret(text: &str, clear_after: Duration) -> Result<(), String> {
    imp::copy_secret(text, clear_after)
}

#[cfg(windows)]
mod imp {
    use std::time::Duration;

    use windows::Win32::Foundation::{HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::core::w;

    const CF_UNICODETEXT: u32 = 13;

    fn open() -> Result<(), String> {
        for _ in 0..20 {
            if unsafe { OpenClipboard(None) }.is_ok() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err("the clipboard is busy".into())
    }

    unsafe fn put(format: u32, bytes: &[u8]) -> Result<(), String> {
        unsafe {
            let mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)).map_err(|e| e.to_string())?;
            let p = GlobalLock(mem) as *mut u8;
            if p.is_null() {
                return Err("out of memory".into());
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len());
            let _ = GlobalUnlock(mem);
            // on success the clipboard owns the memory
            SetClipboardData(format, Some(HANDLE(mem.0))).map(|_| ()).map_err(|e| e.to_string())
        }
    }

    pub fn copy_secret(text: &str, clear_after: Duration) -> Result<(), String> {
        let mut wide: Vec<u8> = Vec::with_capacity(text.len() * 2 + 2);
        for u in text.encode_utf16().chain(std::iter::once(0)) {
            wide.extend_from_slice(&u.to_le_bytes());
        }
        open()?;
        let result = unsafe {
            let r = EmptyClipboard().map_err(|e| e.to_string()).and_then(|_| put(CF_UNICODETEXT, &wide));
            if r.is_ok() {
                // keep it out of clipboard history and cloud clipboard (best effort)
                let dword0 = 0u32.to_le_bytes();
                let hist = RegisterClipboardFormatW(w!("CanIncludeInClipboardHistory"));
                let cloud = RegisterClipboardFormatW(w!("CanUploadToCloudClipboard"));
                let monitor = RegisterClipboardFormatW(w!("ExcludeClipboardContentFromMonitorProcessing"));
                for f in [hist, cloud] {
                    if f != 0 {
                        let _ = put(f, &dword0);
                    }
                }
                if monitor != 0 {
                    let _ = put(monitor, &dword0);
                }
            }
            let _ = CloseClipboard();
            r
        };
        result?;
        let seq = unsafe { GetClipboardSequenceNumber() };
        std::thread::spawn(move || {
            std::thread::sleep(clear_after);
            if unsafe { GetClipboardSequenceNumber() } == seq && open().is_ok() {
                unsafe {
                    let _ = EmptyClipboard();
                    let _ = CloseClipboard();
                }
            }
        });
        Ok(())
    }
}

#[cfg(not(windows))]
mod imp {
    use std::time::Duration;

    pub fn copy_secret(_text: &str, _clear_after: Duration) -> Result<(), String> {
        Err("copying is not available on this system yet".into())
    }
}
