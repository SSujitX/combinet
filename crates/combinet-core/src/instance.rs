//! Only one Combinet runs at a time; starting it again shows the open window.

use std::time::{Duration, Instant};

/// Held for the life of the process.
pub struct InstanceLock {
    #[cfg(windows)]
    _handle: windows_sys::Win32::Foundation::HANDLE,
}

// The handle is only kept to hold the mutex open.
unsafe impl Send for InstanceLock {}
unsafe impl Sync for InstanceLock {}

/// Take the single-instance lock, waiting up to `wait` for a copy that is
/// shutting down (used when restarting as administrator).
pub fn acquire(wait: Duration) -> Option<InstanceLock> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(lock) = try_acquire() {
            return Some(lock);
        }
        if Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[cfg(windows)]
fn try_acquire() -> Option<InstanceLock> {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    let name: Vec<u16> = "Local\\CombinetSingleInstance\0".encode_utf16().collect();
    unsafe {
        let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
        // A null handle means access was denied: an elevated copy owns it.
        if handle.is_null() {
            return None;
        }
        if GetLastError() == ERROR_ALREADY_EXISTS {
            CloseHandle(handle);
            return None;
        }
        Some(InstanceLock { _handle: handle })
    }
}

#[cfg(not(windows))]
fn try_acquire() -> Option<InstanceLock> {
    Some(InstanceLock {})
}

/// Bring the already-running Combinet window to the front.
pub fn show_existing() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{FindWindowW, SW_RESTORE, SetForegroundWindow, ShowWindow};
        let class: Vec<u16> = "Zed::Window\0".encode_utf16().collect();
        let title: Vec<u16> = "Combinet\0".encode_utf16().collect();
        let hwnd = FindWindowW(class.as_ptr(), title.as_ptr());
        if !hwnd.is_null() {
            ShowWindow(hwnd, SW_RESTORE);
            SetForegroundWindow(hwnd);
        }
    }
}
