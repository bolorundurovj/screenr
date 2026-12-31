//! Native window tweaks that Tauri does not expose.

use tauri::{Runtime, WebviewWindow};

#[cfg(target_os = "macos")]
use objc2::{msg_send, runtime::AnyObject};
#[cfg(target_os = "windows")]
use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE};

pub const CAN_EXCLUDE_FROM_CAPTURE: bool = cfg!(any(target_os = "windows", target_os = "macos"));

/// Best effort: older systems and some capture paths ignore the request, so
/// callers must not rely on it alone. Runs on the main thread because both
/// AppKit and the window's owning thread on Windows require it.
pub fn exclude_from_capture<R: Runtime>(window: &WebviewWindow<R>) {
    if !CAN_EXCLUDE_FROM_CAPTURE {
        return;
    }

    let target = window.clone();
    let scheduled = window.run_on_main_thread(move || {
        if let Err(e) = apply_exclusion(&target) {
            eprintln!("could not exclude overlay from capture: {e}");
        }
    });
    if let Err(e) = scheduled {
        eprintln!("could not exclude overlay from capture: {e}");
    }
}

#[cfg(target_os = "windows")]
fn apply_exclusion<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    let hwnd = window.hwnd().map_err(|e| e.to_string())?;
    // Needs Windows 10 2004 or later; earlier builds reject the flag.
    unsafe { SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE) }.map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
fn apply_exclusion<R: Runtime>(window: &WebviewWindow<R>) -> Result<(), String> {
    const NS_WINDOW_SHARING_NONE: usize = 0;

    let ns_window = window.ns_window().map_err(|e| e.to_string())?;
    if ns_window.is_null() {
        return Err("no native window".to_string());
    }
    unsafe {
        let ns_window = &*(ns_window as *const AnyObject);
        let _: () = msg_send![ns_window, setSharingType: NS_WINDOW_SHARING_NONE];
    }
    Ok(())
}

#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn apply_exclusion<R: Runtime>(_window: &WebviewWindow<R>) -> Result<(), String> {
    Ok(())
}
