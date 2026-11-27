//! Only one Combinet runs at a time; starting it again shows the open window.
//! A copy that holds the lock but never opened a window (stuck while starting
//! or exiting) is ended so a new one can start.

use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Held for the life of the process.
pub struct InstanceLock {
    #[cfg(windows)]
    _handle: windows_sys::Win32::Foundation::HANDLE,
}

// The handle is only kept to hold the mutex open.
unsafe impl Send for InstanceLock {}
unsafe impl Sync for InstanceLock {}

fn pid_file() -> PathBuf {
    crate::settings::config_dir().join("instance.pid")
}

/// Take the single-instance lock, waiting up to `wait` for a copy that is
/// shutting down (used when restarting as administrator).
pub fn acquire(wait: Duration) -> Option<InstanceLock> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(lock) = try_acquire() {
            let _ = std::fs::create_dir_all(crate::settings::config_dir());
            let _ = std::fs::write(pid_file(), std::process::id().to_string());
            return Some(lock);
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // Held, but is anyone showing a window? If not, the holder is stuck.
    if find_window().is_none() {
        if let Some(pid) = std::fs::read_to_string(pid_file()).ok().and_then(|t| t.trim().parse::<u32>().ok()) {
            if pid != std::process::id() && end_process(pid) {
                log::warn!("ended a stuck Combinet (pid {pid}) that had no window");
                std::thread::sleep(Duration::from_millis(500));
                return acquire(Duration::from_secs(3)).or_else(|| None);
            }
        }
    }
    None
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

#[cfg(windows)]
fn find_window() -> Option<windows_sys::Win32::Foundation::HWND> {
    use windows_sys::Win32::UI::WindowsAndMessaging::FindWindowW;
    let class: Vec<u16> = "Zed::Window\0".encode_utf16().collect();
    let title: Vec<u16> = "Combinet\0".encode_utf16().collect();
    let hwnd = unsafe { FindWindowW(class.as_ptr(), title.as_ptr()) };
    (!hwnd.is_null()).then_some(hwnd)
}

#[cfg(not(windows))]
fn find_window() -> Option<()> {
    None
}

/// End a stuck Combinet. Only touches a process whose image is Combinet.exe.
#[cfg(windows)]
fn end_process(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, QueryFullProcessImageNameW,
        TerminateProcess,
    };
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok_name = QueryFullProcessImageNameW(h, 0, buf.as_mut_ptr(), &mut len) != 0
            && String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase().ends_with("combinet.exe");
        let done = ok_name && TerminateProcess(h, 1) != 0;
        CloseHandle(h);
        done
    }
}

#[cfg(not(windows))]
fn end_process(_pid: u32) -> bool {
    false
}

/// Bring the Combinet window to the front (also from the tray or another
/// process). Never blocks: a window that is closing may not answer messages.
pub fn show_existing() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsIconic, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindowAsync,
        };
        if let Some(hwnd) = find_window() {
            ShowWindowAsync(hwnd, if IsIconic(hwnd) != 0 { SW_RESTORE } else { SW_SHOW });
            SetForegroundWindow(hwnd);
        }
    }
}

/// Hide the Combinet window (it stays in the tray).
pub fn hide_window() {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindowAsync};
        if let Some(hwnd) = find_window() {
            ShowWindowAsync(hwnd, SW_HIDE);
        }
    }
}
