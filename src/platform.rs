use crate::model::PORTAL_URL;
use crate::storage::{atomic_write, log_line, Paths};
use serde::{Deserialize, Serialize};
use std::ffi::c_void;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::thread::Thread;
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, GlobalFree, LocalFree, ERROR_ALREADY_EXISTS, HANDLE, HWND, LPARAM,
    WPARAM,
};
use windows_sys::Win32::NetworkManagement::IpHelper::{
    CancelMibChangeNotify2, NotifyIpInterfaceChange, MIB_IPINTERFACE_ROW, MIB_NOTIFICATION_TYPE,
};
use windows_sys::Win32::Security::Cryptography::{
    CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegSetValueExW, HKEY,
    HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::{CommandLineToArgvW, ShellExecuteW};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MessageBoxW, PostMessageW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND,
    SW_SHOWNORMAL, WM_APP,
};

pub const WM_APP_SHOW: u32 = WM_APP + 1;
const CF_UNICODETEXT: u32 = 13;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

const CRED_MAGIC: &[u8] = b"STULINK-CREDS-1\n";
const MAX_CRED_PLAINTEXT: usize = 16 * 1024;
const MAX_CRED_FILE: usize = 64 * 1024;
const MAX_CRED_BLOB: usize = 128 * 1024;

fn wipe(bytes: &mut [u8]) {
    for b in bytes.iter_mut() {
        // Volatile writes keep the compiler from optimizing away the cleanup.
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn wipe_ffi(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        unsafe { std::ptr::write_volatile(b, 0) };
    }
    std::sync::atomic::compiler_fence(Ordering::SeqCst);
}

fn dpapi_entropy() -> &'static [u8] {
    b"STULink.credentials.v1"
}

fn protect(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() > MAX_CRED_PLAINTEXT {
        return Err("凭据数据超过大小上限".into());
    }
    let mut input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut entropy_bytes = dpapi_entropy().to_vec();
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: entropy_bytes.len() as u32,
        pbData: entropy_bytes.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let desc = wide("STULink 校园网账号");
    let ok = unsafe {
        CryptProtectData(
            &mut input,
            desc.as_ptr(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        if !out.pbData.is_null() {
            unsafe { LocalFree(out.pbData as *mut c_void) };
        }
        return Err(format!("Windows 当前用户加密失败（错误 {}）", unsafe {
            GetLastError()
        }));
    }
    let result = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        wipe_ffi(std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize));
        LocalFree(out.pbData as *mut c_void);
    }
    Ok(result)
}

fn unprotect(blob: &[u8]) -> Result<Vec<u8>, String> {
    if blob.is_empty() || blob.len() > MAX_CRED_BLOB {
        return Err("凭据文件大小异常，请清除后重新填写账号".into());
    }
    let mut input = CRYPT_INTEGER_BLOB {
        cbData: blob.len() as u32,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut entropy_bytes = dpapi_entropy().to_vec();
    let entropy = CRYPT_INTEGER_BLOB {
        cbData: entropy_bytes.len() as u32,
        pbData: entropy_bytes.as_mut_ptr(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &mut input,
            ptr::null_mut(),
            &entropy,
            ptr::null(),
            ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out,
        )
    };
    if ok == 0 {
        if !out.pbData.is_null() {
            unsafe { LocalFree(out.pbData as *mut c_void) };
        }
        return Err(format!(
            "无法解密已保存的凭据（可能换了电脑或 Windows 用户；错误 {}）。请重新填写账号。",
            unsafe { GetLastError() }
        ));
    }
    if out.pbData.is_null() || out.cbData as usize > MAX_CRED_PLAINTEXT {
        if !out.pbData.is_null() {
            unsafe {
                wipe_ffi(std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize));
                LocalFree(out.pbData as *mut c_void);
            }
        }
        return Err("凭据解密结果大小异常，请清除后重新填写账号".into());
    }
    let result = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        wipe_ffi(std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize));
        LocalFree(out.pbData as *mut c_void);
    }
    Ok(result)
}

/// Encrypt credentials for the current Windows user with DPAPI and persist
/// them atomically. The plaintext never touches disk or the log.
pub fn save_credentials(path: &Path, creds: &Credentials) -> Result<(), String> {
    if creds.username.trim().is_empty() || creds.password.is_empty() {
        return Err("学号和密码都不能为空".into());
    }
    let mut plain = serde_json::to_vec(creds).map_err(|e| format!("凭据序列化失败：{}", e))?;
    let protected = match protect(&plain) {
        Ok(v) => v,
        Err(e) => {
            wipe(&mut plain);
            return Err(e);
        }
    };
    wipe(&mut plain);
    let mut file = Vec::with_capacity(CRED_MAGIC.len() + protected.len());
    file.extend_from_slice(CRED_MAGIC);
    file.extend_from_slice(&protected);
    atomic_write(path, &file).map_err(|e| format!("保存凭据文件失败：{}（{}）", path.display(), e))
}

/// Load and decrypt saved credentials. Ok(None) means no account is saved.
pub fn load_credentials(path: &Path) -> Result<Option<Credentials>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取凭据文件失败：{}", e)),
    };
    if meta.len() as usize > MAX_CRED_FILE {
        return Err("凭据文件大小异常，请清除后重新填写账号".into());
    }
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("读取凭据文件失败：{}", e)),
    };
    if data.len() <= CRED_MAGIC.len() || &data[..CRED_MAGIC.len()] != CRED_MAGIC {
        return Err("凭据文件格式无效，请清除后重新填写账号".into());
    }
    let mut plain = unprotect(&data[CRED_MAGIC.len()..])?;
    let parsed: Result<Credentials, _> = serde_json::from_slice(&plain);
    wipe(&mut plain);
    let creds = parsed.map_err(|_| "凭据内容无法解析，请清除后重新填写账号".to_string())?;
    if creds.username.trim().is_empty() || creds.password.is_empty() {
        return Err("凭据内容不完整，请清除后重新填写账号".into());
    }
    Ok(Some(creds))
}

pub enum Instance {
    Acquired(SingleInstance),
    AlreadyRunning,
}

pub struct SingleInstance {
    handle: HANDLE,
}
impl Drop for SingleInstance {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Create the per-session single-instance mutex. On Windows this is scoped to
/// the current logon session, matching the tray app model.
pub fn acquire_single_instance() -> Result<Instance, String> {
    let name = wide("Local\\STULink.SingleInstance.v1");
    let handle = unsafe { CreateMutexW(ptr::null(), 1, name.as_ptr()) };
    if handle.is_null() {
        let e = unsafe { GetLastError() };
        return Err(format!("无法创建单实例标记（错误 {}）", e));
    }
    let err = unsafe { GetLastError() };
    if err == ERROR_ALREADY_EXISTS {
        unsafe {
            CloseHandle(handle);
        }
        return Ok(Instance::AlreadyRunning);
    }
    Ok(Instance::Acquired(SingleInstance { handle }))
}

pub fn notify_already_running() {
    let class = wide("STULinkMainWindow");
    let hwnd: HWND = unsafe { FindWindowW(class.as_ptr(), ptr::null()) };
    if !hwnd.is_null() {
        unsafe {
            PostMessageW(hwnd, WM_APP_SHOW, 0, 0);
        }
    }
    let text = wide("STULink 已在运行，本次不会启动第二个实例。\n请查看系统托盘图标（任务栏右下角的“^”溢出区）。");
    let caption = wide("STULink");
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}

fn reg_string(root: HKEY, subkey: &str, value: Option<&str>) -> Option<String> {
    let sub = wide(subkey);
    let name = value.map(wide);
    let name_ptr = name.as_ref().map_or(ptr::null(), |v| v.as_ptr());
    let mut bytes: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            root,
            sub.as_ptr(),
            name_ptr,
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            ptr::null_mut(),
            &mut bytes,
        )
    };
    if status != 0 || bytes < 2 {
        return None;
    }
    let mut buf = vec![0u16; (bytes as usize) / 2 + 1];
    let mut size = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            root,
            sub.as_ptr(),
            name_ptr,
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// Resolve the current user's default http handler and start it directly.
/// ShellExecuteW normally does this for us, but some sandboxed/restricted
/// launchers return a success code from ShellExecuteW without ever creating
/// the browser process. Directly starting the registered handler is still
/// the user's own default browser and only hands it http://1.1.1.2/.
fn launch_default_http_handler(url: &str) -> Result<(), String> {
    let prog_id = reg_string(
        HKEY_CURRENT_USER,
        "Software\\Microsoft\\Windows\\Shell\\Associations\\UrlAssociations\\http\\UserChoice",
        Some("ProgId"),
    )
    .ok_or_else(|| "未找到默认浏览器登记".to_string())?;
    let template = reg_string(
        HKEY_CLASSES_ROOT,
        &format!("{}\\shell\\open\\command", prog_id),
        None,
    )
    .or_else(|| reg_string(HKEY_CLASSES_ROOT, "http\\shell\\open\\command", None))
    .ok_or_else(|| "未找到默认浏览器的启动命令".to_string())?;
    let command = if template.contains("%1") {
        template.replace("%1", url)
    } else if template.contains("%L") {
        template.replace("%L", url)
    } else {
        format!("{} \"{}\"", template.trim_end(), url)
    };
    let cmdline = wide(&command);
    let mut argc = 0i32;
    let argv = unsafe { CommandLineToArgvW(cmdline.as_ptr(), &mut argc) };
    if argv.is_null() || argc < 1 {
        return Err("无法解析默认浏览器启动命令".to_string());
    }
    let mut args = Vec::new();
    for i in 0..argc as isize {
        let raw = unsafe { *argv.offset(i) };
        if raw.is_null() {
            continue;
        }
        let mut len = 0usize;
        while unsafe { *raw.add(len) } != 0 {
            len += 1;
        }
        args.push(String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(raw, len)
        }));
    }
    unsafe {
        LocalFree(argv as *mut c_void);
    }
    if args.is_empty() {
        return Err("默认浏览器启动命令为空".to_string());
    }
    std::process::Command::new(&args[0])
        .args(&args[1..])
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动默认浏览器失败：{}", e))
}

pub fn open_portal() -> Result<(), String> {
    let direct_error = match launch_default_http_handler(PORTAL_URL) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    // Fallbacks for unusual handlers that are not plain command lines.
    let url = wide(PORTAL_URL);
    let result = unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            ptr::null(),
            url.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize > 32 {
        return Ok(());
    }
    // Some restricted launchers block ShellExecuteW for the child process.
    // Handing just the URL to the interactive Explorer resolves the same
    // default http association without opening a file-manager window.
    match std::process::Command::new("explorer.exe")
        .arg(PORTAL_URL)
        .spawn()
    {
        Ok(_) => Ok(()),
        Err(e) => Err(format!(
            "无法调用系统默认浏览器打开 {}（{}；ShellExecute 返回 {}；explorer: {}）",
            PORTAL_URL, direct_error, result as isize, e
        )),
    }
}

pub fn copy_text(hwnd: HWND, text: &str) -> Result<(), String> {
    let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let bytes = units.len() * 2;
    unsafe {
        if OpenClipboard(hwnd) == 0 {
            return Err("无法打开剪贴板（可能被其他程序占用），请稍后再试".into());
        }
        if EmptyClipboard() == 0 {
            CloseClipboard();
            return Err("无法清空剪贴板".into());
        }
        let mem = GlobalAlloc(GMEM_MOVEABLE, bytes);
        if mem.is_null() {
            CloseClipboard();
            return Err("无法为剪贴板分配内存".into());
        }
        let dst = GlobalLock(mem) as *mut u16;
        if dst.is_null() {
            GlobalFree(mem);
            CloseClipboard();
            return Err("无法写入剪贴板内存".into());
        }
        ptr::copy_nonoverlapping(units.as_ptr(), dst, units.len());
        GlobalUnlock(mem);
        if SetClipboardData(CF_UNICODETEXT, mem) == ptr::null_mut() {
            GlobalFree(mem);
            CloseClipboard();
            return Err("无法把文本放入剪贴板".into());
        }
        CloseClipboard();
    }
    Ok(())
}

pub fn is_dark_theme() -> bool {
    let sub = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize");
    let value = wide("AppsUseLightTheme");
    let mut data: u32 = 1;
    let mut size: u32 = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            ptr::null_mut(),
            &mut data as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    status == 0 && data == 0
}

/// Create/update or remove the current-user Run entry. No admin rights needed.
pub fn get_autostart() -> Result<Option<String>, String> {
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = wide("STULink");
    let mut buf = [0u16; 4096];
    let mut bytes = (buf.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ,
            ptr::null_mut(),
            buf.as_mut_ptr() as *mut c_void,
            &mut bytes,
        )
    };
    if status == 2 {
        return Ok(None);
    }
    if status != 0 {
        return Err(format!("读取开机启动项失败（Windows 错误 {}）", status));
    }
    let units = ((bytes as usize) / 2).min(buf.len());
    let text = String::from_utf16_lossy(&buf[..units]);
    Ok(Some(text.trim_end_matches('\0').to_string()))
}

/// Create/update or remove the current-user Run entry. No admin rights needed.
pub fn set_autostart(enabled: bool, exe: &Path) -> Result<(), String> {
    let subkey = wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let mut key: HKEY = ptr::null_mut();
    let status = unsafe {
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            subkey.as_ptr(),
            0,
            ptr::null(),
            0,
            KEY_SET_VALUE,
            ptr::null(),
            &mut key,
            ptr::null_mut(),
        )
    };
    if status != 0 {
        return Err(format!(
            "无法打开当前用户的开机启动项（Windows 错误 {}），可能被安全软件或组策略限制",
            status
        ));
    }
    let name = wide("STULink");
    let result = if enabled {
        let command = format!("\"{}\" --autostart", exe.display());
        let data = wide(&command);
        let bytes = (data.len() * 2) as u32;
        let s = unsafe {
            RegSetValueExW(
                key,
                name.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                bytes,
            )
        };
        if s == 0 {
            Ok(())
        } else {
            Err(format!("写入开机启动项失败（Windows 错误 {}）", s))
        }
    } else {
        let s = unsafe { RegDeleteValueW(key, name.as_ptr()) };
        // ERROR_FILE_NOT_FOUND (2) means it was already absent: success.
        if s == 0 || s == 2 {
            Ok(())
        } else {
            Err(format!("删除开机启动项失败（Windows 错误 {}）", s))
        }
    };
    unsafe {
        RegCloseKey(key);
    }
    result?;
    let actual = get_autostart()?;
    if enabled {
        let expected = autostart_command(exe);
        if actual.as_deref() != Some(expected.as_str()) {
            return Err("开机启动项写入后校验失败，请检查安全软件或组策略限制".into());
        }
    } else if actual.is_some() {
        return Err("开机启动项删除后仍然存在，请检查安全软件或组策略限制".into());
    }
    Ok(())
}

pub fn autostart_command(exe: &Path) -> String {
    format!("\"{}\" --autostart", exe.display())
}

pub fn _unused_wparam(_: WPARAM, _: LPARAM) {}

// ---------------------------------------------------------------------------
// Network interface watcher.
//
// Campus Wi-Fi associations and hotspot/Ethernet switches change the Windows
// IP interface table. Registering for that notification lets the worker wake
// immediately and re-probe the portal, without polling the network while it is
// known to be off campus. The callback only touches an atomic flag and unparks
// the already-owned worker thread, so it is safe in a system callback context.
// ---------------------------------------------------------------------------

static NETWORK_CHANGED: AtomicBool = AtomicBool::new(false);
static NETWORK_WAKE_THREAD: OnceLock<Mutex<Option<Thread>>> = OnceLock::new();

pub fn register_network_wake_thread(thread: Thread) {
    let slot = NETWORK_WAKE_THREAD.get_or_init(|| Mutex::new(None));
    if let Ok(mut guard) = slot.lock() {
        *guard = Some(thread);
    }
}

pub fn take_network_changed() -> bool {
    NETWORK_CHANGED.swap(false, Ordering::AcqRel)
}

#[cfg(test)]
pub fn mark_network_changed_for_test() {
    NETWORK_CHANGED.store(true, Ordering::Release);
}

unsafe extern "system" fn on_ip_interface_changed(
    _context: *const c_void,
    _row: *const MIB_IPINTERFACE_ROW,
    _notification: MIB_NOTIFICATION_TYPE,
) {
    NETWORK_CHANGED.store(true, Ordering::Release);
    if let Some(slot) = NETWORK_WAKE_THREAD.get() {
        if let Ok(guard) = slot.lock() {
            if let Some(thread) = guard.as_ref() {
                thread.unpark();
            }
        }
    }
}

pub struct NetworkWatcher {
    handle: HANDLE,
}

impl NetworkWatcher {
    pub fn start(paths: &Paths) -> Self {
        let mut handle: HANDLE = ptr::null_mut();
        // AF_UNSPEC (0): watch IPv4 and IPv6. initial_notification=false: do not
        // synthesize a change; the worker's normal first check handles startup.
        let err = unsafe {
            NotifyIpInterfaceChange(
                0u16,
                Some(on_ip_interface_changed),
                ptr::null(),
                0u8,
                &mut handle,
            )
        };
        if err == 0 {
            log_line(
                paths,
                "INFO",
                "网络监听：已注册 Windows 网络接口变化通知（有线/Wi-Fi/热点切换会自动重新检测）",
            );
            Self { handle }
        } else {
            log_line(
                paths,
                "WARN",
                &format!(
                    "网络监听注册失败（Windows 错误 {}）；当前不在校园网而自动暂停时，请在接入校园网后点击“立即检查”",
                    err
                ),
            );
            Self {
                handle: ptr::null_mut(),
            }
        }
    }
}

impl Drop for NetworkWatcher {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                let _ = CancelMibChangeNotify2(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}
