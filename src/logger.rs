//! Logging is implemented in `storage.rs` so it stays available before platform
//! services (DPAPI, single-instance mutex) are initialised. This module only
//! re-exports the small interface used by the engine and UI.

pub use crate::storage::{early_log, log_info, log_line, read_log_tail, LogInfo};

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use windows_sys::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_POINTERS,
};

static CRASH_PATH: OnceLock<Mutex<PathBuf>> = OnceLock::new();

fn default_crash_path() -> PathBuf {
    std::env::temp_dir().join("STULink").join("crash.log")
}

fn append_crash(path: &Path, line: &str) {
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{}", line);
        let _ = f.flush();
    }
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn record_crash(line: &str) {
    let fallback = default_crash_path();
    let chosen = CRASH_PATH
        .get()
        .and_then(|m| m.try_lock().ok().map(|g| g.clone()))
        .unwrap_or_else(|| fallback.clone());
    append_crash(&chosen, line);
    if chosen != fallback {
        append_crash(&fallback, line);
    }
}

/// Route crash records into the chosen data directory's `logs` folder. Called
/// again once the real data directory is known; earlier records stay in temp.
pub fn set_crash_log_dir(logs_dir: &Path) {
    let next = logs_dir.join("crash.log");
    let _ = fs::create_dir_all(logs_dir);
    if let Some(slot) = CRASH_PATH.get() {
        if let Ok(mut g) = slot.lock() {
            *g = next;
        }
    } else {
        let _ = CRASH_PATH.set(Mutex::new(next));
    }
}

unsafe extern "system" fn unhandled_exception_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    if !info.is_null() {
        let rec = (*info).ExceptionRecord;
        if !rec.is_null() {
            let code = (*rec).ExceptionCode;
            let address = (*rec).ExceptionAddress;
            record_crash(&format!(
                "unix={} [CRASH] 未处理的结构化异常 code=0x{:08X} address={:p}",
                unix_secs(),
                code as u32,
                address
            ));
        }
    }
    // EXCEPTION_CONTINUE_SEARCH: leave normal WER crash handling in place.
    0
}

/// Install panic and native unhandled-exception recorders as early as possible.
pub fn install_crash_handlers() {
    if CRASH_PATH.get().is_none() {
        let _ = CRASH_PATH.set(Mutex::new(default_crash_path()));
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let location = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "未知位置".into());
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "非字符串 panic 负载".to_string()
        };
        record_crash(&format!(
            "unix={} [CRASH] panic thread={} at {}: {}",
            unix_secs(),
            std::thread::current().name().unwrap_or("unnamed"),
            location,
            payload.replace(['\r', '\n'], " ")
        ));
        previous(info);
    }));
    unsafe {
        SetUnhandledExceptionFilter(Some(unhandled_exception_filter));
    }
}
