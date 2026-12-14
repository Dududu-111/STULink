use crate::model::{day_key, fmt_datetime, now_ms, HistoryData, Settings};
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use windows_sys::Win32::Storage::FileSystem::{
    MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

#[derive(Clone)]
pub struct Paths {
    pub root: PathBuf,
    pub fallback_reason: Option<String>,
    pub explicit: bool,
}

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const MAX_SETTINGS_BYTES: u64 = 256 * 1024;
const MAX_HISTORY_BYTES: u64 = 16 * 1024 * 1024;
const MAX_LOG_BYTES: u64 = 2 * 1024 * 1024;

fn wide(s: &std::ffi::OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Write bytes to a sibling temporary file and atomically replace the destination.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "路径没有父目录"))?;
    fs::create_dir_all(parent)?;
    let name = path.file_name().and_then(|s| s.to_str()).unwrap_or("data");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".{}.{}.{}.{}.tmp", name, std::process::id(), stamp, seq));
    let write_result = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.flush()?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let wtmp = wide(tmp.as_os_str());
    let wdst = wide(path.as_os_str());
    let ok = unsafe {
        MoveFileExW(
            wtmp.as_ptr(),
            wdst.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        let _ = fs::remove_file(&tmp);
        return Err(err);
    }
    Ok(())
}

fn writable(dir: &Path) -> Result<(), String> {
    fs::create_dir_all(dir).map_err(|e| format!("无法创建目录：{}", e))?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let probe = dir.join(format!(".stulink-write-test-{}-{}", std::process::id(), seq));
    let res = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new().write(true).create_new(true).open(&probe)?;
        f.write_all(b"ok")?;
        f.flush()?;
        Ok(())
    })();
    let _ = fs::remove_file(&probe);
    res.map_err(|e| format!("目录不可写：{}", e))
}

fn env_dir(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// Ask Windows for the current user's known folder instead of trusting an
/// inherited environment block. Some launchers (and sandboxed shells) omit
/// LOCALAPPDATA/APPDATA, which used to make the app fall back to %TEMP%.
fn known_folder(id: &windows_sys::core::GUID) -> Option<PathBuf> {
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::UI::Shell::SHGetKnownFolderPath;
    let mut raw: *mut u16 = std::ptr::null_mut();
    let hr = unsafe { SHGetKnownFolderPath(id, 0, std::ptr::null_mut(), &mut raw) };
    if hr < 0 || raw.is_null() {
        return None;
    }
    let mut len = 0usize;
    unsafe {
        while *raw.add(len) != 0 {
            len += 1;
        }
        let path = std::ffi::OsString::from_wide(std::slice::from_raw_parts(raw, len));
        CoTaskMemFree(raw as *const c_void);
        let p = PathBuf::from(path);
        if p.as_os_str().is_empty() {
            None
        } else {
            Some(p)
        }
    }
}

impl Paths {
    pub fn discover() -> Self {
        let explicit = env_dir("STULINK_DATA_DIR");
        if let Some(dir) = explicit {
            match writable(&dir) {
                Ok(()) => {
                    return Self {
                        root: dir,
                        fallback_reason: None,
                        explicit: true,
                    }
                }
                Err(e) => {
                    let tmp = std::env::temp_dir().join("STULink");
                    let reason = format!(
                        "用户指定的数据目录 {} 不可用（{}），已回退到 {}",
                        dir.display(),
                        e,
                        tmp.display()
                    );
                    let _ = writable(&tmp);
                    return Self {
                        root: tmp,
                        fallback_reason: Some(reason),
                        explicit: true,
                    };
                }
            }
        }
        let local = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_LocalAppData)
            .or_else(|| env_dir("LOCALAPPDATA"))
            .unwrap_or_else(std::env::temp_dir)
            .join("STULink");
        let roaming = known_folder(&windows_sys::Win32::UI::Shell::FOLDERID_RoamingAppData)
            .or_else(|| env_dir("APPDATA"))
            .unwrap_or_else(std::env::temp_dir)
            .join("STULink");
        let temp = std::env::temp_dir().join("STULink");
        // A green build may live in a folder writable by the current user
        // even when a locked-down launcher blocks the profile/temp folders.
        // Use a clearly named sibling directory only after both profile
        // locations (and before the volatile temp directory).
        let portable = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("STULink-Data")));
        let mut candidates = vec![local, roaming];
        if let Some(dir) = portable {
            if !candidates.contains(&dir) {
                candidates.push(dir);
            }
        }
        candidates.push(temp.clone());
        let mut reasons = Vec::new();
        for cand in &candidates {
            match writable(cand) {
                Ok(()) => {
                    return Self {
                        root: cand.clone(),
                        fallback_reason: if reasons.is_empty() {
                            None
                        } else {
                            Some(format!("{}；已改用 {}", reasons.join("；"), cand.display()))
                        },
                        explicit: false,
                    }
                }
                Err(e) => reasons.push(format!("{} 不可写（{}）", cand.display(), e)),
            }
        }
        Self {
            root: temp,
            fallback_reason: Some(format!("{}；可能无法保存数据", reasons.join("；"))),
            explicit: false,
        }
    }

    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }
    pub fn history_file(&self) -> PathBuf {
        self.root.join("history.json")
    }
    pub fn credentials_file(&self) -> PathBuf {
        self.root.join("credentials.dat")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn today_log_file(&self) -> PathBuf {
        self.logs_dir()
            .join(format!("app-{}.log", day_key(now_ms())))
    }
}

pub fn load_settings(paths: &Paths) -> Settings {
    let path = paths.settings_file();
    let Ok(meta) = fs::metadata(&path) else {
        return Settings::default();
    };
    if meta.len() > MAX_SETTINGS_BYTES {
        log_line(paths, "WARN", "settings.json 超过大小上限，已忽略并使用默认设置");
        return Settings::default();
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return Settings::default();
    };
    match serde_json::from_str::<Settings>(&text) {
        Ok(s) if s.validate().is_ok() => s,
        Ok(_) | Err(_) => {
            log_line(
                paths,
                "WARN",
                "settings.json 无法解析或内容不合法，已备份并使用默认设置",
            );
            let bak = paths
                .root
                .join(format!("settings.broken-{}.json", now_ms()));
            let _ = fs::copy(&path, &bak);
            Settings::default()
        }
    }
}

pub fn save_settings(paths: &Paths, s: &Settings) -> Result<(), String> {
    let json = serde_json::to_vec_pretty(s).map_err(|e| format!("设置序列化失败：{}", e))?;
    atomic_write(&paths.settings_file(), &json).map_err(|e| format!("写入设置文件失败：{}", e))
}

pub fn load_history(paths: &Paths) -> HistoryData {
    let path = paths.history_file();
    let Ok(meta) = fs::metadata(&path) else {
        return HistoryData::default();
    };
    if meta.len() > MAX_HISTORY_BYTES {
        log_line(paths, "WARN", "history.json 超过大小上限，已忽略并重新开始记录");
        return HistoryData::default();
    }
    let Ok(text) = fs::read_to_string(&path) else {
        return HistoryData::default();
    };
    match serde_json::from_str::<HistoryData>(&text) {
        Ok(h) => h,
        Err(_) => {
            log_line(paths, "WARN", "history.json 无法解析，已备份并重新开始记录");
            let bak = paths.root.join(format!("history.broken-{}.json", now_ms()));
            let _ = fs::copy(&path, &bak);
            HistoryData::default()
        }
    }
}

pub fn save_history(paths: &Paths, h: &HistoryData) -> Result<(), String> {
    let json = serde_json::to_vec(h).map_err(|e| format!("历史序列化失败：{}", e))?;
    atomic_write(&paths.history_file(), &json).map_err(|e| format!("写入历史文件失败：{}", e))
}

fn append_file(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p)?;
    }
    if fs::metadata(path).map(|m| m.len() > MAX_LOG_BYTES).unwrap_or(false) {
        let backup = path.with_extension("log.1");
        let _ = fs::remove_file(&backup);
        let _ = fs::rename(path, &backup);
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    f.write_all(line.as_bytes())?;
    f.write_all(b"\r\n")?;
    Ok(())
}

fn clean(msg: &str) -> String {
    let mut out = String::new();
    for ch in msg.chars() {
        if out.chars().count() >= 4000 {
            break;
        }
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    out
}

/// Append one line to the per-day application log.
pub fn log_line(paths: &Paths, level: &str, msg: &str) {
    let line = format!("{} [{:<5}] {}", fmt_datetime(now_ms()), level, clean(msg));
    let _ = append_file(&paths.today_log_file(), &line);
}

pub fn early_log_path() -> PathBuf {
    std::env::temp_dir().join("STULink-early.log")
}

/// Startup log, available before (and independent of) the writable data directory decision.
pub fn early_log(msg: &str) {
    let line = format!("{} [EARLY] {}", fmt_datetime(now_ms()), clean(msg));
    let _ = append_file(&early_log_path(), &line);
}

#[derive(Clone, Debug)]
pub struct LogInfo {
    pub path: String,
    pub size: u64,
    pub updated_ms: i64,
}

pub fn log_info(paths: &Paths) -> LogInfo {
    let path = paths.today_log_file();
    let meta = fs::metadata(&path).ok();
    let size = meta.as_ref().map(|m| m.len()).unwrap_or(0);
    let updated_ms = meta
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    LogInfo {
        path: path.display().to_string(),
        size,
        updated_ms,
    }
}

/// Return the tail of today's log, with the newest line at the end.
pub fn read_log_tail(paths: &Paths, max_bytes: usize) -> String {
    let path = paths.today_log_file();
    let Ok(mut f) = fs::File::open(&path) else {
        return String::new();
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0) as usize;
    let start = len.saturating_sub(max_bytes);
    if f.seek(SeekFrom::Start(start as u64)).is_err() {
        return String::new();
    }
    let mut data = Vec::new();
    if f.take(max_bytes as u64).read_to_end(&mut data).is_err() {
        return String::new();
    }
    let mut text = String::from_utf8_lossy(&data).into_owned();
    if start > 0 {
        if let Some(pos) = text.find('\n') {
            text = text[pos + 1..].to_string();
        }
    }
    text.trim_end().to_string()
}

pub fn delete_credentials(paths: &Paths) -> Result<(), String> {
    let path = paths.credentials_file();
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("无法清除凭据文件：{}", e)),
    }
}

pub fn touch_dummy_for_test(dir: &Path) -> Result<(), String> {
    writable(dir)
}

pub fn _force_write_cfg(path: &Path, s: &Settings) -> Result<(), String> {
    let bytes = serde_json::to_vec(s).map_err(|e| e.to_string())?;
    atomic_write(path, &bytes).map_err(|e| e.to_string())
}

pub fn _ctypes_marker(_: *mut c_void) {}
