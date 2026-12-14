#![windows_subsystem = "windows"]
//! STULink — an unofficial, local-only Shantou University campus network
//! auto-login and flow dashboard for Windows. No browser engine, no service,
//! no telemetry, and no payment or top-up features.

#![allow(dead_code)]

mod auto_start;
mod engine;
#[allow(unused_imports)]
mod logger;
mod model;
mod platform;
mod portal;
mod storage;
mod ui;

use platform::Instance;

fn main() {
    logger::install_crash_handlers();
    // Per-monitor DPI awareness keeps text and hit targets crisp at 125–200%.
    // The UI itself works in DIPs and maps its drawing to physical pixels.
    unsafe {
        use windows_sys::Win32::UI::HiDpi::*;
        if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) == 0 {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
        }
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let autostart = args.iter().any(|a| a == "--autostart");
    let hidden = autostart || args.iter().any(|a| a == "--hidden" || a == "--background");
    let early = format!(
        "STULink {} 启动（autostart={} hidden={}）",
        env!("CARGO_PKG_VERSION"),
        autostart,
        hidden
    );
    storage::early_log(&early);
    let _instance_guard = match platform::acquire_single_instance() {
        Ok(Instance::AlreadyRunning) => {
            storage::early_log("检测到已有 STULink 实例在运行：新实例退出并提示用户查看托盘图标");
            platform::notify_already_running();
            return;
        }
        Ok(Instance::Acquired(guard)) => {
            storage::early_log("单实例标记已取得");
            Some(guard)
        }
        Err(e) => {
            storage::early_log(&format!("单实例标记创建失败：{}", e));
            // Continuing without the mutex is better than silently not starting;
            // the failure is still recorded in the early startup log.
            None
        }
    };
    // The startup log lives in the temp directory so very early failures are
    // still diagnosable; the normal daily log is created once Paths is chosen.
    if let Err(e) = unsafe { ui::run(!hidden) } {
        storage::early_log(&format!("STULink 启动失败：{}", e));
        let text: Vec<u16> = format!(
            "STULink 无法启动：{}\n\n启动早期日志：{}",
            e,
            storage::early_log_path().display()
        )
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
        let title: Vec<u16> = "STULink 启动失败"
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                0x10,
            );
        }
    }
}
