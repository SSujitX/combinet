//! Administrator rights, needed to create the virtual network adapter.

/// True when this process runs as administrator.
pub fn is_elevated() -> bool {
    #[cfg(windows)]
    unsafe {
        windows_sys::Win32::UI::Shell::IsUserAnAdmin() != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Open a file the way Explorer would (an installer gets its UAC prompt).
pub fn shell_open(path: &std::path::Path, params: &str) -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        let verb = wide(std::ffi::OsStr::new("open"));
        let file = wide(path.as_os_str());
        let args = wide(std::ffi::OsStr::new(params));
        // The shell needs COM on the calling thread; harmless when it is already set up.
        unsafe {
            use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
            CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        }
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                args.as_ptr(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if result as isize <= 32 {
            anyhow::bail!("Windows did not start {}", path.display());
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = (path, params);
        anyhow::bail!("only supported on Windows")
    }
}

/// Start this program again as administrator (Windows shows a UAC prompt).
/// Returns `Ok` once the new copy is launching; the caller should then quit.
pub fn relaunch_elevated() -> anyhow::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let exe = std::env::current_exe()?;
        let wide = |s: &std::ffi::OsStr| s.encode_wide().chain(Some(0)).collect::<Vec<u16>>();
        let verb = wide(std::ffi::OsStr::new("runas"));
        let params = wide(std::ffi::OsStr::new(crate::startup::RELAUNCH_ARG));
        let file = wide(exe.as_os_str());
        // The shell needs COM on the calling thread; harmless when it is already set up.
        unsafe {
            use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx};
            CoInitializeEx(std::ptr::null(), (COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE) as u32);
        }
        let result = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                file.as_ptr(),
                params.as_ptr(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        // ShellExecuteW returns a value greater than 32 on success.
        if result as isize <= 32 {
            anyhow::bail!("Windows did not start Combinet as administrator");
        }
        Ok(())
    }
    #[cfg(not(windows))]
    {
        anyhow::bail!("only supported on Windows")
    }
}
