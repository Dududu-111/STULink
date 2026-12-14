//! Current-user Windows startup integration (HKCU Run, no service, no admin).
//! The registry value always points at the executable that is running now.

/// Enable or disable per-user auto-start for this executable.
pub fn set_enabled(enabled: bool) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法取得当前程序路径：{}", e))?;
    crate::platform::set_autostart(enabled, &exe)
}

/// Read back the Run value for diagnostics/tests.
pub fn current_command() -> Option<String> {
    crate::platform::get_autostart().ok().flatten()
}
