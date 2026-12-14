//! Native Win32 user interface for STULink.
//!
//! The app deliberately uses only classic Win32/GDI controls and owner-drawn
//! buttons (no WebView, no Electron, no external UI runtime). All text is drawn
//! with the fonts already present on Windows. The only background work is the
//! single worker thread in `engine`; while every window is hidden no timers run.

pub mod dialogs;

use crate::engine::{lock_shared, request_check, request_reset_and_check, SharedRef};
use crate::model::{
    fmt_bytes, fmt_datetime, month_dates, now_ms, week_dates, AppState, AppStatus, PlanKind,
    QuotaInfo,
};
use crate::platform;
use crate::storage::log_line;
use chrono::{Datelike, Local, NaiveDate, Timelike};
use std::mem::size_of;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use windows_sys::Win32::Foundation::{
    GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::DwmSetWindowAttribute;
use windows_sys::Win32::Graphics::Gdi::{
    AlphaBlend, Arc, BeginPaint, CreateBitmap, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW,
    Ellipse, EndPaint, FillRect, GetDC, GetStockObject, GetTextExtentPoint32W, InvalidateRect,
    LineTo, MoveToEx, Polygon, Polyline, RedrawWindow, ReleaseDC, RoundRect, SelectObject,
    SetArcDirection, SetBkColor, SetBkMode, SetMapMode, SetTextColor, SetViewportExtEx,
    SetWindowExtEx, StretchBlt, UpdateWindow, AC_SRC_ALPHA, AC_SRC_OVER, AD_CLOCKWISE, BITMAPINFO,
    BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HBRUSH, HDC, HFONT, HGDIOBJ,
    MM_ANISOTROPIC, NULL_BRUSH, NULL_PEN, PAINTSTRUCT, PS_SOLID, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::{
    SetWindowTheme, DRAWITEMSTRUCT, ODS_DISABLED, ODS_FOCUS, ODS_SELECTED, ODT_BUTTON,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_LEFT, VK_RIGHT};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_INFO, NIF_MESSAGE, NIF_TIP, NIIF_INFO, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::MoveWindow;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AdjustWindowRectEx, AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW,
    DefWindowProcW, DestroyIcon, DestroyWindow, DispatchMessageW, GetClientRect, GetCursorPos,
    GetDlgItem, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, GetWindowRect, GetWindowTextLengthW,
    GetWindowTextW, IsWindow, IsWindowVisible, KillTimer, LoadCursorW, LoadIconW, LoadImageW,
    MessageBoxW, PostMessageW, PostQuitMessage, RegisterClassW, SendMessageW, SetForegroundWindow,
    SetTimer, SetWindowLongPtrW, SetWindowTextW, ShowWindow, SystemParametersInfoW, TrackPopupMenu,
    TranslateMessage, CREATESTRUCTW, HICON, ICONINFO, MSG, SM_CXICON, SM_CXSCREEN, SM_CXSMICON,
    SM_CYSCREEN, SPI_GETWORKAREA, WNDCLASSW,
};

pub const WM_APP: u32 = 0x8000;
pub const WM_TRAY: u32 = WM_APP + 10;
pub const WM_SHOWAPP: u32 = WM_APP + 1;
pub const WM_STATE_CHANGED: u32 = WM_APP + 2;
pub const WM_REFRESH_VIEW: u32 = WM_APP + 3;
/// Worker -> UI-thread request to show a tray balloon. The LPARAM owns a boxed
/// `(String, String)` (title, body) and is freed by `main_proc`.
pub const WM_NOTIFY_BALLOON: u32 = WM_APP + 4;

pub const WM_CREATE: u32 = 0x0001;
pub const WM_DESTROY: u32 = 0x0002;
pub const WM_PAINT: u32 = 0x000F;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_DRAWITEM: u32 = 0x002B;
pub const WM_COMMAND: u32 = 0x0111;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_LBUTTONDOWN: u32 = 0x0201;
pub const WM_LBUTTONUP: u32 = 0x0202;
pub const WM_LBUTTONDBLCLK: u32 = 0x0203;
pub const WM_RBUTTONUP: u32 = 0x0205;
pub const WM_SETICON: u32 = 0x0080;
pub const WM_CONTEXTMENU: u32 = 0x007B;
pub const WM_CTLCOLORSTATIC: u32 = 0x0138;
pub const WM_CTLCOLOREDIT: u32 = 0x0133;

pub const WS_OVERLAPPED: u32 = 0;
pub const WS_CAPTION: u32 = 0x00C00000;
pub const WS_SYSMENU: u32 = 0x00080000;
pub const WS_MINIMIZEBOX: u32 = 0x00020000;
pub const WS_CLIPCHILDREN: u32 = 0x02000000;
pub const WS_CLIPSIBLINGS: u32 = 0x04000000;
pub const WS_TABSTOP: u32 = 0x00010000;
pub const WS_CHILD: u32 = 0x40000000;
pub const WS_VISIBLE: u32 = 0x10000000;
pub const WS_VSCROLL: u32 = 0x00200000;
pub const WS_EX_CLIENTEDGE: u32 = 0x00000200;

pub const SW_HIDE_I: i32 = 0;
pub const SW_SHOWNORMAL_I: i32 = 1;
pub const SW_SHOW_I: i32 = 5;

pub const DT_LEFT: u32 = 0;
pub const DT_CENTER: u32 = 1;
pub const DT_RIGHT: u32 = 2;
pub const DT_VCENTER: u32 = 4;
pub const DT_BOTTOM: u32 = 8;
pub const DT_WORDBREAK: u32 = 0x10;
pub const DT_SINGLELINE: u32 = 0x20;
pub const DT_NOPREFIX: u32 = 0x800;
pub const DT_END_ELLIPSIS: u32 = 0x8000;
pub const DT_TOP: u32 = 0;

// Menu / main action IDs. These are shared between the tray menu and main
// panel buttons, so the two entry points always execute identical code.
pub const CMD_SHOW: usize = 1;
pub const CMD_CHECK: usize = 2;
pub const CMD_TOGGLE: usize = 3;
pub const CMD_PORTAL: usize = 4;
pub const CMD_DATA: usize = 5;
pub const CMD_SETTINGS: usize = 6;
pub const CMD_EXIT: usize = 7;

// Main-panel control IDs.
pub const IDC_MAIN_CHECK: usize = 101;
pub const IDC_MAIN_TOGGLE: usize = 102;
pub const IDC_MAIN_ACCOUNT: usize = 103;
pub const IDC_MAIN_DATA: usize = 104;
pub const IDC_MAIN_SETTINGS: usize = 105;
pub const IDC_MAIN_PORTAL: usize = 106;
pub const IDC_BANNER: usize = 107;

pub const TIMER_UI: usize = 1;
pub const MAIN_W: i32 = 1000;
pub const MAIN_H: i32 = 860;
pub const WEEK_CARD: (i32, i32, i32, i32) = (32, 364, 456, 328);
pub const MONTH_CARD: (i32, i32, i32, i32) = (512, 364, 456, 328);
pub const PLOT_LEFT: i32 = 72;
pub const PLOT_RIGHT: i32 = 24;
pub const PLOT_TOP: i32 = 104;
pub const PLOT_BASE: i32 = 258;
/// Vertical space inserted above the dashboard when an actionable banner is shown.
pub const BANNER_SHIFT: i32 = 72;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ChartFocus {
    Week,
    Month,
}

pub struct Banner {
    pub title: String,
    pub body: String,
    pub action: &'static str,
    pub action_id: usize,
    pub tone: Tone,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Info,
    Warn,
    Danger,
}

pub struct Ui {
    pub shared: SharedRef,
    pub main: HWND,
    pub settings: HWND,
    pub account: HWND,
    pub data: HWND,
    pub tray_added: bool,
    pub tray_icon: HICON,
    pub tray_key: i32,
    pub tray_failure_logged: bool,
    pub dark: bool,
    pub dpi: i32,
    pub exiting: bool,
    pub timer_active: bool,
    pub theme_polls: u32,
    pub last_countdown: String,
    pub ctl_font: HFONT,
    pub mono_font: HFONT,
    pub week_sel: usize,
    pub month_sel: usize,
    pub chart_focus: ChartFocus,
    pub settings_draft_paused: bool,
    pub ctl_brush: HBRUSH,
    pub bg_brush: HBRUSH,
    pub log_brush: HBRUSH,
    pub data_snapshot: u64,
    pub data_initialized: bool,
    pub hinst: *mut std::ffi::c_void,
}

static mut UI: *mut Ui = null_mut();
/// Lock-free handle for the single worker thread, which must never dereference
/// the UI-owned `UI` pointer. Windows messages are delivered on the UI thread.
static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

/// The product icon is embedded as a PE resource by build.rs (RT_GROUP_ICON
/// id 1). Keeping these HICONs alive for the process lifetime lets the main
/// window, dialogs and taskbar all show the real STULink mark instead of the
/// generic Windows placeholder application icon.
static mut APP_ICON_BIG: HICON = null_mut();
static mut APP_ICON_SMALL: HICON = null_mut();

unsafe fn load_app_icons() {
    if APP_ICON_BIG.is_null() {
        let big = GetSystemMetrics(SM_CXICON).max(32);
        let small = GetSystemMetrics(SM_CXSMICON).max(16);
        let hinst = GetModuleHandleW(null());
        APP_ICON_BIG = LoadImageW(hinst, 1usize as *const u16, 1, big, big, 0) as HICON;
        APP_ICON_SMALL = LoadImageW(hinst, 1usize as *const u16, 1, small, small, 0) as HICON;
        if APP_ICON_BIG.is_null() {
            APP_ICON_BIG = LoadIconW(null_mut(), 32512 as *const u16);
        }
        if APP_ICON_SMALL.is_null() {
            APP_ICON_SMALL = APP_ICON_BIG;
        }
    }
}

pub unsafe fn apply_app_icons(hwnd: HWND) {
    if hwnd.is_null() {
        return;
    }
    if !APP_ICON_BIG.is_null() {
        SendMessageW(hwnd, WM_SETICON, 1, APP_ICON_BIG as LPARAM); // ICON_BIG
    }
    if !APP_ICON_SMALL.is_null() {
        SendMessageW(hwnd, WM_SETICON, 0, APP_ICON_SMALL as LPARAM); // ICON_SMALL
    }
}

pub unsafe fn ui_ref<'a>() -> &'a mut Ui {
    &mut *UI
}

pub fn now_secs() -> i64 {
    now_ms() / 1000
}

pub fn colorref(hex: u32) -> u32 {
    let r = (hex >> 16) & 0xFF;
    let g = (hex >> 8) & 0xFF;
    let b = hex & 0xFF;
    r | (g << 8) | (b << 16)
}

#[derive(Clone)]
pub struct Palette {
    pub bg: u32,
    pub card: u32,
    pub text: u32,
    pub secondary: u32,
    pub muted: u32,
    pub accent: u32,
    pub accent2: u32,
    pub accent_hover: u32,
    pub accent_pressed: u32,
    pub border: u32,
    pub border_strong: u32,
    pub track: u32,
    pub soft: u32,
    pub ok: u32,
    pub ok_bg: u32,
    pub warn: u32,
    pub danger: u32,
    pub warn_bg: u32,
    pub danger_bg: u32,
    pub log_bg: u32,
    pub white: u32,
    pub on_primary: u32,
    pub input_bg: u32,
    pub input_border: u32,
    pub disabled_bg: u32,
    pub disabled_text: u32,
    pub focus_ring: u32,
    pub bar: u32,
    pub chart_selected: u32,
    pub chart_highlight: u32,
    pub chart_grid: u32,
    pub chart_baseline: u32,
    pub chart_missing: u32,
    pub primary_fill: u32,
    pub danger_fill: u32,
    pub logo_bg: u32,
    pub logo_fg: u32,
    pub hero_bg: u32,
    pub hero_border: u32,
    pub hero_text: u32,
    pub hero_secondary: u32,
    pub hero_muted: u32,
    pub hero_track: u32,
    pub hero_divider: u32,
    pub hero_accent: u32,
    pub hero_warn: u32,
    pub hero_danger: u32,
    pub hero_stale_bg: u32,
    pub hero_stale_fg: u32,
}

/// "Quiet instrument" design tokens. Light and dark share the same semantic
/// roles; the traffic hero card is always the single deep-ink focal surface.
pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            bg: colorref(0x0D141F),
            card: colorref(0x161F2D),
            text: colorref(0xF2F5FA),
            secondary: colorref(0xC0CCDB),
            muted: colorref(0x91A3B8),
            accent: colorref(0x7DB8FF),
            accent2: colorref(0x7DB8FF),
            accent_hover: colorref(0x98CAFF),
            accent_pressed: colorref(0x66A6F5),
            border: colorref(0x29374A),
            border_strong: colorref(0x3A4B62),
            track: colorref(0x1B2839),
            soft: colorref(0x1B2D46),
            ok: colorref(0x63D6A5),
            ok_bg: colorref(0x14352D),
            warn: colorref(0xF3BE67),
            danger: colorref(0xFF9B9B),
            warn_bg: colorref(0x3B2B14),
            danger_bg: colorref(0x402126),
            log_bg: colorref(0x0F1826),
            white: colorref(0xFFFFFF),
            on_primary: colorref(0x08182B),
            input_bg: colorref(0x0F1826),
            input_border: colorref(0x3A4B62),
            disabled_bg: colorref(0x1C2939),
            disabled_text: colorref(0x62758D),
            focus_ring: colorref(0x9BC6FF),
            bar: colorref(0x4C8EF5),
            chart_selected: colorref(0x8AC4FF),
            chart_highlight: colorref(0x1B3252),
            chart_grid: colorref(0x243448),
            chart_baseline: colorref(0x354960),
            chart_missing: colorref(0x8398B2),
            primary_fill: colorref(0x7DB8FF),
            danger_fill: colorref(0xC83E4D),
            logo_bg: colorref(0x7DB8FF),
            logo_fg: colorref(0x0D1B2E),
            hero_bg: colorref(0x162B4D),
            hero_border: colorref(0x2B4E80),
            hero_text: colorref(0xF7FAFF),
            hero_secondary: colorref(0xC3D5EE),
            hero_muted: colorref(0xA1BADB),
            hero_track: colorref(0x31517C),
            hero_divider: colorref(0x31527E),
            hero_accent: colorref(0x78C0FF),
            hero_warn: colorref(0xFFD166),
            hero_danger: colorref(0xFF9B9B),
            hero_stale_bg: colorref(0x503A16),
            hero_stale_fg: colorref(0xFFD98E),
        }
    } else {
        Palette {
            bg: colorref(0xF5F6F8),
            card: colorref(0xFFFFFF),
            text: colorref(0x142033),
            secondary: colorref(0x43536A),
            muted: colorref(0x607087),
            accent: colorref(0x245BDB),
            accent2: colorref(0x245BDB),
            accent_hover: colorref(0x1B4DC6),
            accent_pressed: colorref(0x1740A4),
            border: colorref(0xDFE6EF),
            border_strong: colorref(0xC9D4E2),
            track: colorref(0xF1F4F8),
            soft: colorref(0xE8F0FF),
            ok: colorref(0x0D7551),
            ok_bg: colorref(0xE6F5EE),
            warn: colorref(0x8A5000),
            danger: colorref(0xB4232C),
            warn_bg: colorref(0xFFF3DC),
            danger_bg: colorref(0xFDECEC),
            log_bg: colorref(0x0F1826),
            white: colorref(0xFFFFFF),
            on_primary: colorref(0xFFFFFF),
            input_bg: colorref(0xFFFFFF),
            input_border: colorref(0xC9D4E2),
            disabled_bg: colorref(0xEEF2F6),
            disabled_text: colorref(0x8492A5),
            focus_ring: colorref(0x245BDB),
            bar: colorref(0x4F81E5),
            chart_selected: colorref(0x2359D4),
            chart_highlight: colorref(0xF0F5FF),
            chart_grid: colorref(0xE8EDF4),
            chart_baseline: colorref(0xC8D3E1),
            chart_missing: colorref(0x7C8CA1),
            primary_fill: colorref(0x245BDB),
            danger_fill: colorref(0xB4232C),
            logo_bg: colorref(0x245BDB),
            logo_fg: colorref(0xFFFFFF),
            hero_bg: colorref(0x11284A),
            hero_border: colorref(0x1D3D6C),
            hero_text: colorref(0xF7FAFF),
            hero_secondary: colorref(0xC3D5EE),
            hero_muted: colorref(0x9DB7D8),
            hero_track: colorref(0x2B4A75),
            hero_divider: colorref(0x2A4A74),
            hero_accent: colorref(0x72BFFF),
            hero_warn: colorref(0xFFD166),
            hero_danger: colorref(0xFF9B9B),
            hero_stale_bg: colorref(0x503A16),
            hero_stale_fg: colorref(0xFFD98E),
        }
    }
}

pub const SANS: &str = "Microsoft YaHei UI";
pub const MONO: &str = "Consolas";

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn u16_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub unsafe fn get_text(hwnd: HWND) -> String {
    if hwnd.is_null() {
        return String::new();
    }
    let len = GetWindowTextLengthW(hwnd);
    let mut buf = vec![0u16; (len.max(0) as usize) + 1];
    let n = GetWindowTextW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize])
}

pub unsafe fn set_text(hwnd: HWND, s: &str) {
    let w = wide(s);
    SetWindowTextW(hwnd, w.as_ptr());
}

pub unsafe fn message_box(owner: HWND, text: &str, title: &str, flags: u32) -> i32 {
    let t = wide(title);
    let b = wide(text);
    MessageBoxW(owner, b.as_ptr(), t.as_ptr(), flags)
}

pub fn create_font_raw(px: i32, weight: i32, face: &str) -> HFONT {
    let w = wide(face);
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            5, // CLEARTYPE_QUALITY
            0,
            w.as_ptr(),
        )
    }
}

/// Convert a design pixel (DIP, 96 dpi) to physical pixels for a given DPI.
pub fn dip_px_at(dip: i32, dpi: i32) -> i32 {
    ((dip as f64) * (dpi.max(96) as f64) / 96.0).round() as i32
}

/// Convert DIP to physical pixels using the running UI's DPI.
pub fn px(dip: i32) -> i32 {
    let dpi = unsafe {
        if UI.is_null() {
            96
        } else {
            (*UI).dpi
        }
    };
    dip_px_at(dip, dpi)
}

/// Map a DC so painting can stay in logical DIP coordinates while the window
/// is sized in physical pixels. This keeps 150% displays crisp instead of
/// shrinking the whole interface into a tiny physical-pixel layout.
pub unsafe fn map_dc_to_dip(
    hdc: HDC,
    logical_w: i32,
    logical_h: i32,
    physical_w: i32,
    physical_h: i32,
) {
    SetMapMode(hdc, MM_ANISOTROPIC);
    SetWindowExtEx(hdc, logical_w, logical_h, null_mut());
    SetViewportExtEx(hdc, physical_w, physical_h, null_mut());
}

pub struct Fonts {
    pub brand: HFONT,
    pub f9: HFONT,
    pub f10: HFONT,
    pub f10b: HFONT,
    pub f11: HFONT,
    pub f11b: HFONT,
    pub f12: HFONT,
    pub f13: HFONT,
    pub f13b: HFONT,
    pub f14: HFONT,
    pub f14b: HFONT,
    pub f16: HFONT,
    pub f16b: HFONT,
    pub f18: HFONT,
    pub f18b: HFONT,
    pub f20b: HFONT,
    pub f22b: HFONT,
    pub f24b: HFONT,
    pub f26b: HFONT,
    pub f28b: HFONT,
    pub f44b: HFONT,
    pub f48b: HFONT,
}

impl Fonts {
    pub fn new() -> Self {
        Self {
            brand: create_font_raw(25, 700, "Segoe UI"),
            f9: create_font_raw(11, 400, SANS),
            f10: create_font_raw(12, 400, SANS),
            f10b: create_font_raw(12, 700, SANS),
            f11: create_font_raw(13, 400, SANS),
            f11b: create_font_raw(13, 700, SANS),
            f12: create_font_raw(14, 400, SANS),
            f13: create_font_raw(14, 400, SANS),
            f13b: create_font_raw(14, 700, SANS),
            f14: create_font_raw(15, 400, SANS),
            f14b: create_font_raw(16, 700, SANS),
            f16: create_font_raw(16, 400, SANS),
            f16b: create_font_raw(16, 700, SANS),
            f18: create_font_raw(18, 400, SANS),
            f18b: create_font_raw(20, 700, SANS),
            f20b: create_font_raw(20, 700, SANS),
            f22b: create_font_raw(22, 700, SANS),
            f24b: create_font_raw(24, 700, SANS),
            f26b: create_font_raw(26, 700, SANS),
            f28b: create_font_raw(28, 700, SANS),
            f44b: create_font_raw(46, 700, "Segoe UI"),
            f48b: create_font_raw(48, 700, "Segoe UI"),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [
                self.brand, self.f9, self.f10, self.f10b, self.f11, self.f11b, self.f12, self.f13,
                self.f13b, self.f14, self.f14b, self.f16, self.f16b, self.f18, self.f18b,
                self.f20b, self.f22b, self.f24b, self.f26b, self.f28b, self.f44b, self.f48b,
            ] {
                if !f.is_null() {
                    DeleteObject(f as HGDIOBJ);
                }
            }
        }
    }
}

pub unsafe fn fill_rect(hdc: HDC, rect: &RECT, color: u32) {
    let brush = CreateSolidBrush(color);
    FillRect(hdc, rect, brush);
    DeleteObject(brush as HGDIOBJ);
}

pub unsafe fn fill_round(hdc: HDC, rect: &RECT, radius: i32, color: u32) {
    let brush = CreateSolidBrush(color);
    let old = SelectObject(hdc, brush);
    let pen = CreatePen(PS_SOLID, 1, color);
    let oldp = SelectObject(hdc, pen);
    RoundRect(
        hdc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius * 2,
        radius * 2,
    );
    SelectObject(hdc, oldp);
    SelectObject(hdc, old);
    DeleteObject(pen);
    DeleteObject(brush as HGDIOBJ);
}

pub unsafe fn stroke_round(hdc: HDC, rect: &RECT, radius: i32, color: u32, width: i32) {
    let pen = CreatePen(PS_SOLID, width.max(1), color);
    let oldp = SelectObject(hdc, pen);
    let oldb = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    RoundRect(
        hdc,
        rect.left,
        rect.top,
        rect.right,
        rect.bottom,
        radius * 2,
        radius * 2,
    );
    SelectObject(hdc, oldb);
    SelectObject(hdc, oldp);
    DeleteObject(pen);
}

pub unsafe fn draw_text(hdc: HDC, text: &str, rect: &RECT, font: HFONT, color: u32, flags: u32) {
    let mut r = *rect;
    let w: Vec<u16> = text.encode_utf16().collect();
    SetBkMode(hdc, TRANSPARENT as i32);
    SetTextColor(hdc, color);
    let old = SelectObject(hdc, font);
    DrawTextW(hdc, w.as_ptr(), w.len() as i32, &mut r, flags);
    SelectObject(hdc, old);
}

pub unsafe fn measure_text(hdc: HDC, text: &str, font: HFONT) -> (i32, i32) {
    let w: Vec<u16> = text.encode_utf16().collect();
    let mut sz = SIZE { cx: 0, cy: 0 };
    let old = SelectObject(hdc, font);
    GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32, &mut sz);
    SelectObject(hdc, old);
    (sz.cx, sz.cy)
}

pub unsafe fn hline(hdc: HDC, x1: i32, y: i32, x2: i32, color: u32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let old = SelectObject(hdc, pen);
    MoveToEx(hdc, x1, y, null_mut());
    LineTo(hdc, x2, y);
    SelectObject(hdc, old);
    DeleteObject(pen);
}

pub unsafe fn draw_ring(
    hdc: HDC,
    cx: i32,
    cy: i32,
    radius: i32,
    thickness: i32,
    color: u32,
    start_deg: f32,
    sweep_deg: f32,
) {
    let pen = CreatePen(PS_SOLID, thickness.max(1), color);
    let oldp = SelectObject(hdc, pen);
    let oldb = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    let mut norm = sweep_deg.rem_euclid(360.0);
    if norm < 0.05 {
        norm = 360.0;
    }
    if norm >= 359.9 {
        Ellipse(hdc, cx - radius, cy - radius, cx + radius, cy + radius);
    } else {
        let a0 = (start_deg as f64).to_radians();
        let a1 = (start_deg as f64 + norm as f64).to_radians();
        let x0 = cx + ((radius as f64) * a0.cos()).round() as i32;
        let y0 = cy + ((radius as f64) * a0.sin()).round() as i32;
        let x1 = cx + ((radius as f64) * a1.cos()).round() as i32;
        let y1 = cy + ((radius as f64) * a1.sin()).round() as i32;
        let old_dir = SetArcDirection(hdc, AD_CLOCKWISE);
        Arc(
            hdc,
            cx - radius,
            cy - radius,
            cx + radius,
            cy + radius,
            x0,
            y0,
            x1,
            y1,
        );
        SetArcDirection(hdc, old_dir);
    }
    SelectObject(hdc, oldb);
    SelectObject(hdc, oldp);
    DeleteObject(pen);
}

pub fn plan_label(plan: PlanKind) -> &'static str {
    match plan {
        PlanKind::Metered => "按流量套餐",
        PlanKind::Unlimited => "不限量套餐",
        PlanKind::Zero => "未订阅或额度为 0",
        PlanKind::Unknown => "未知",
    }
}

pub fn status_label(status: AppStatus) -> &'static str {
    match status {
        AppStatus::Connected => "已连接",
        AppStatus::Starting => "正在启动",
        AppStatus::Authenticating => "认证中",
        AppStatus::Retrying => "重试中",
        AppStatus::Paused => "已暂停",
        AppStatus::NeedsAccount => "需要账号",
        AppStatus::NotCampus => "当前不在校园网",
        AppStatus::Offline => "当前离线",
        AppStatus::NightOffline => "夜间静默",
        AppStatus::QueryFailed => "查询失败",
        AppStatus::PasswordRejected => "密码被门户拒绝",
    }
}

/// True when the displayed portal data has not been refreshed for roughly
/// three check periods (at least three minutes). Such numbers are dimmed and
/// explicitly marked as potentially expired.
pub fn data_stale(state: &AppState) -> bool {
    let Some(q) = &state.quota else { return false };
    if q.plan == PlanKind::Unknown || q.updated_ms <= 0 {
        return false;
    }
    let now = now_ms();
    let interval_ms = state
        .settings
        .effective_interval_secs(state.settings.is_night(minute_now()))
        as i64
        * 1000;
    let limit = interval_ms.saturating_mul(3).max(180_000);
    now.saturating_sub(q.updated_ms) > limit
}

fn minute_now() -> u32 {
    Local::now().time().hour() * 60 + Local::now().time().minute()
}

pub fn quota_short_text(q: Option<&QuotaInfo>) -> String {
    match q {
        None => "未知".into(),
        Some(q) => match q.plan {
            PlanKind::Unlimited => "不限量".into(),
            PlanKind::Zero => "未订阅或额度为 0".into(),
            PlanKind::Unknown => "未知".into(),
            PlanKind::Metered => q
                .remaining()
                .map(fmt_bytes)
                .unwrap_or_else(|| "未知".into()),
        },
    }
}

pub fn remaining_parts(q: &QuotaInfo) -> (String, String) {
    match q.plan {
        PlanKind::Unlimited => ("不限量".to_string(), String::new()),
        PlanKind::Zero => ("0".to_string(), "B".to_string()),
        PlanKind::Unknown => ("--".to_string(), String::new()),
        PlanKind::Metered => match q.remaining() {
            None => ("--".to_string(), String::new()),
            Some(v) => {
                let s = fmt_bytes(v);
                match s.split_once(' ') {
                    Some((n, u)) => (n.to_string(), u.to_string()),
                    None => (s, String::new()),
                }
            }
        },
    }
}

pub fn quota_summary(q: &QuotaInfo) -> String {
    match q.plan {
        PlanKind::Unlimited => "不限量套餐".into(),
        PlanKind::Zero => "未订阅或额度为 0".into(),
        PlanKind::Unknown => "未知（未显示推测数值）".into(),
        PlanKind::Metered => {
            let base = q.base_bytes.map(fmt_bytes).unwrap_or_else(|| "未知".into());
            match q.addon_bytes {
                Some(a) if a > 0 => format!("{} + 加购 {}", base, fmt_bytes(a)),
                _ => base,
            }
        }
    }
}

pub fn banner_for(state: &AppState) -> Option<Banner> {
    if !state.has_account {
        return Some(Banner {
            title: "还没有保存校园网账号".into(),
            body: "填写学号和密码后即可开始自动认证；凭据只在本机加密保存。".into(),
            action: "填写账号",
            action_id: IDC_MAIN_ACCOUNT,
            tone: Tone::Info,
        });
    }
    if state.password_rejected || state.status == AppStatus::PasswordRejected {
        return Some(Banner {
            title: "密码被门户拒绝".into(),
            body: "自动重试已停止。请更新密码，保存后会解除限制并立即重试。".into(),
            action: "更新密码",
            action_id: IDC_MAIN_ACCOUNT,
            tone: Tone::Danger,
        });
    }
    if state.settings.paused || state.status == AppStatus::Paused {
        if state.detail.contains("冻结") || state.detail.contains("账号被限制") {
            return Some(Banner {
                title: "账号被冻结，已停止自动重试".into(),
                body: "门户提示账号被冻结或限制。请等待解冻或联系学校网络服务中心，不要频繁重试或反复点“继续自动登录”。".into(),
                action: "查看日志",
                action_id: IDC_MAIN_DATA,
                tone: Tone::Danger,
            });
        }
        let auto = state.auto_paused_until_ms.unwrap_or(0) > now_ms();
        return Some(Banner {
            title: if auto {
                "连续失败后已自动暂停".into()
            } else {
                "自动登录已暂停".into()
            },
            body: if auto {
                "连续失败达到阈值，已暂停自动认证；等待结束后自动恢复，也可以现在继续。".into()
            } else {
                "自动认证已暂停，不会在后台提交登录；恢复后会继续正常巡检。".into()
            },
            action: "继续自动登录",
            action_id: IDC_MAIN_TOGGLE,
            tone: if auto { Tone::Warn } else { Tone::Info },
        });
    }
    match state.status {
        AppStatus::NotCampus => {
            if state.settings.force_not_campus {
                return Some(Banner {
                    title: "已手动设为非校园网".into(),
                    body: "强制按非校园网处理已开启：不探测门户、不提交登录；关闭该选项并保存后才会恢复自动检测。".into(),
                    action: "查看设置",
                    action_id: IDC_MAIN_SETTINGS,
                    tone: Tone::Warn,
                });
            }
            return Some(Banner {
                title: "当前不在校园网".into(),
                body: "已暂停定时检查，没有提交登录；切回校园网（有线或 Wi-Fi）后会自动重新检测，也可以立即检查。".into(),
                action: "立即检查",
                action_id: IDC_MAIN_CHECK,
                tone: Tone::Warn,
            })
        }
        AppStatus::Retrying => {
            return Some(Banner {
                title: "正在重试自动登录".into(),
                body: "上次登录未成功，正在按退避间隔重试，不会高频提交。".into(),
                action: "立即检查",
                action_id: IDC_MAIN_CHECK,
                tone: Tone::Warn,
            })
        }
        AppStatus::QueryFailed => {
            return Some(Banner {
                title: "流量查询失败".into(),
                body: "旧数据可能已过期或尚无可靠数据；稍后会自动重试。".into(),
                action: "立即检查",
                action_id: IDC_MAIN_CHECK,
                tone: Tone::Warn,
            })
        }
        AppStatus::Offline | AppStatus::NightOffline => {
            return Some(Banner {
                title: if state.status == AppStatus::NightOffline {
                    "当前不在线 · 夜间静默".into()
                } else {
                    "当前离线".into()
                },
                body: if state.status == AppStatus::NightOffline {
                    "夜间会话未在线，按当前设置不主动登录；夜间窗口结束后会恢复。".into()
                } else {
                    "门户尚未确认在线会话；可在“账号与密码”中检查凭据后立即重试。".into()
                },
                action: if state.status == AppStatus::NightOffline { "查看设置" } else { "立即检查" },
                action_id: if state.status == AppStatus::NightOffline { IDC_MAIN_SETTINGS } else { IDC_MAIN_CHECK },
                tone: Tone::Info,
            })
        }
        _ => {}
    }
    if let Some(q) = &state.quota {
        if q.plan == PlanKind::Zero {
            return Some(Banner {
                title: "未订阅或额度为 0".into(),
                body: "门户显示当前账号没有可用流量套餐。本工具不提供充值、加购或支付。".into(),
                action: "查看数据",
                action_id: IDC_MAIN_DATA,
                tone: Tone::Warn,
            });
        }
    }
    None
}

pub fn countdown_text(state: &AppState, now: i64) -> String {
    if state.settings.paused {
        "下次检查：自动登录已暂停".into()
    } else if state.status == AppStatus::Paused {
        match state.auto_paused_until_ms {
            Some(t) if t > now => {
                let secs = (t - now + 999) / 1000;
                format!("自动暂停中：约 {:02}:{:02} 后恢复", secs / 60, secs % 60)
            }
            _ => "下次检查：自动登录已暂停".into(),
        }
    } else if state.password_rejected {
        "下次检查：已停止（密码被门户拒绝）".into()
    } else if !state.has_account {
        "下次检查：等待填写账号".into()
    } else if state.status == AppStatus::NotCampus {
        "下次检查：已暂停（非校园网）".into()
    } else if state.status == AppStatus::QueryFailed {
        // A failed query already has its own status and retry banner. Showing
        // a ticking (and exponentially growing) countdown here is misleading.
        "下次检查：查询失败，稍后自动重试".into()
    } else if state.status == AppStatus::Offline {
        "下次检查：当前不在线".into()
    } else if state.status == AppStatus::NightOffline {
        "下次检查：夜间低频保活".into()
    } else if let Some(t) = state.next_check_ms {
        let secs = ((t - now) + 999).max(0) / 1000;
        if secs >= 3600 {
            format!(
                "下次检查：{:02}:{:02}:{:02}",
                secs / 3600,
                (secs % 3600) / 60,
                secs % 60
            )
        } else {
            format!("下次检查：{:02}:{:02}", secs / 60, secs % 60)
        }
    } else {
        "下次检查：—".into()
    }
}

pub unsafe fn create_owner_button(
    parent: HWND,
    id: usize,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    inst: *mut std::ffi::c_void,
) -> HWND {
    let cls = wide("BUTTON");
    let label = wide(text);
    CreateWindowExW(
        0,
        cls.as_ptr(),
        label.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | WS_CLIPSIBLINGS | 0x0B, // BS_OWNERDRAW
        px(x),
        px(y),
        px(w),
        px(h),
        parent,
        id as *mut std::ffi::c_void,
        inst,
        null(),
    )
}

pub unsafe fn create_edit(
    parent: HWND,
    id: usize,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    style_extra: u32,
    font: HFONT,
    inst: *mut std::ffi::c_void,
) -> HWND {
    let cls = wide("EDIT");
    let label = wide(text);
    let hwnd = CreateWindowExW(
        WS_EX_CLIENTEDGE,
        cls.as_ptr(),
        label.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | 0x0080 | style_extra, // ES_AUTOHSCROLL
        px(x),
        px(y),
        px(w),
        px(h),
        parent,
        id as *mut std::ffi::c_void,
        inst,
        null(),
    );
    if !hwnd.is_null() {
        SendMessageW(hwnd, 0x0030, font as WPARAM, 1); // WM_SETFONT
    }
    hwnd
}

pub unsafe fn create_checkbox(
    parent: HWND,
    id: usize,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    font: HFONT,
    inst: *mut std::ffi::c_void,
) -> HWND {
    let cls = wide("BUTTON");
    let label = wide(text);
    let hwnd = CreateWindowExW(
        0,
        cls.as_ptr(),
        label.as_ptr(),
        WS_CHILD | WS_VISIBLE | WS_TABSTOP | 0x000B, // BS_OWNERDRAW (theme-aware checkbox)
        px(x),
        px(y),
        px(w),
        px(h),
        parent,
        id as *mut std::ffi::c_void,
        inst,
        null(),
    );
    if !hwnd.is_null() {
        SendMessageW(hwnd, 0x0030, font as WPARAM, 1);
    }
    hwnd
}

pub unsafe fn set_checked(hwnd: HWND, value: bool) {
    if !hwnd.is_null() {
        // BS_OWNERDRAW buttons do not carry BM_GETCHECK state; keep our own
        // flag in GWLP_USERDATA and repaint.
        SetWindowLongPtrW(hwnd, -21, if value { 1 } else { 0 });
        InvalidateRect(hwnd, null(), 1);
    }
}

pub unsafe fn is_checked(hwnd: HWND) -> bool {
    !hwnd.is_null() && GetWindowLongPtrW(hwnd, -21) == 1
}

pub fn is_primary_button(id: usize) -> bool {
    matches!(
        id,
        IDC_BANNER
            | dialogs::IDC_SAVE_CREDS
            | dialogs::IDC_SAVE_SETTINGS
            | dialogs::IDC_DATA_REFRESH
    )
}

pub fn is_danger_button(id: usize) -> bool {
    matches!(id, dialogs::IDC_CLEAR_CREDS)
}

/// Low-emphasis "ghost" actions: they live on the card/canvas without a
/// permanent box and only gain a surface on press/focus.
pub fn is_ghost_button(id: usize) -> bool {
    matches!(
        id,
        IDC_MAIN_ACCOUNT
            | IDC_MAIN_DATA
            | IDC_MAIN_SETTINGS
            | IDC_MAIN_PORTAL
            | dialogs::IDC_SET_DEFAULTS
            | dialogs::IDC_DATA_CLOSE
    )
}

impl Ui {
    pub fn new(shared: SharedRef, hinst: *mut std::ffi::c_void) -> Self {
        let dark = platform::is_dark_theme();
        let dpi = unsafe { GetDpiForSystem() } as i32;
        let dpi = if dpi < 96 { 96 } else { dpi };
        let now_local = Local::now();
        let week_sel = now_local.weekday().num_days_from_monday() as usize;
        let month_sel = now_local.day().saturating_sub(1) as usize;
        unsafe {
            Self {
                shared,
                main: null_mut(),
                settings: null_mut(),
                account: null_mut(),
                data: null_mut(),
                tray_added: false,
                tray_icon: null_mut(),
                tray_key: -1,
                tray_failure_logged: false,
                dark,
                dpi,
                exiting: false,
                timer_active: false,
                theme_polls: 0,
                last_countdown: String::new(),
                ctl_font: create_font_raw(dip_px_at(14, dpi), 400, SANS),
                mono_font: create_font_raw(dip_px_at(14, dpi), 400, MONO),
                week_sel,
                month_sel,
                chart_focus: ChartFocus::Week,
                settings_draft_paused: false,
                ctl_brush: CreateSolidBrush(palette(dark).input_bg),
                bg_brush: CreateSolidBrush(palette(dark).bg),
                log_brush: CreateSolidBrush(palette(dark).log_bg),
                data_snapshot: 0,
                data_initialized: false,
                hinst,
            }
        }
    }

    pub unsafe fn update_tray(&mut self) {
        if self.main.is_null() {
            return;
        }
        let (status, tip) = {
            let sh = lock_shared(&self.shared);
            let st = sh.state.status;
            let mut tip = format!(
                "STULink · {} · 剩余 {}",
                status_label(st),
                quota_short_text(sh.state.quota.as_ref())
            );
            if sh.state.settings.paused && st != AppStatus::Paused {
                tip.push_str(" · 已暂停");
            }
            (st, tip)
        };
        let (rgb, glyph, key) = tray_style(status);
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.main;
        nid.uID = 1;
        nid.uCallbackMessage = WM_TRAY;
        if !self.tray_added {
            let icon = make_tray_icon(rgb, glyph);
            if icon.is_null() {
                return;
            }
            self.tray_icon = icon;
            self.tray_key = key;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.hIcon = icon;
            fill_fixed(&mut nid.szTip, &tip);
            let ok = Shell_NotifyIconW(NIM_ADD, &nid);
            if ok == 0 {
                let err = GetLastError();
                if !self.tray_failure_logged {
                    let paths = lock_shared(&self.shared).paths.clone();
                    log_line(
                        &paths,
                        "WARN",
                        &format!(
                            "托盘图标添加失败：Shell_NotifyIconW(NIM_ADD) 返回 0，GetLastError={}",
                            err
                        ),
                    );
                    self.tray_failure_logged = true;
                }
                return;
            }
            self.tray_added = true;
        } else {
            if key != self.tray_key {
                let icon = make_tray_icon(rgb, glyph);
                if !icon.is_null() {
                    nid.uFlags = NIF_ICON;
                    nid.hIcon = icon;
                    if Shell_NotifyIconW(NIM_MODIFY, &nid) != 0 {
                        let old = self.tray_icon;
                        self.tray_icon = icon;
                        self.tray_key = key;
                        if !old.is_null() {
                            DestroyIcon(old);
                        }
                    } else if !icon.is_null() {
                        DestroyIcon(icon);
                    }
                }
            }
            let mut nid2: NOTIFYICONDATAW = std::mem::zeroed();
            nid2.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid2.hWnd = self.main;
            nid2.uID = 1;
            nid2.uCallbackMessage = WM_TRAY;
            nid2.uFlags = NIF_TIP;
            fill_fixed(&mut nid2.szTip, &tip);
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid2);
        }
    }

    pub unsafe fn show_balloon(&self, title: &str, body: &str) -> bool {
        if !self.tray_added {
            return false;
        }
        let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
        nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.main;
        nid.uID = 1;
        nid.uFlags = NIF_INFO;
        nid.dwInfoFlags = NIIF_INFO;
        fill_fixed(&mut nid.szInfoTitle, title);
        fill_fixed(&mut nid.szInfo, body);
        Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
    }

    pub unsafe fn ensure_timer(&mut self) {
        if !self.timer_active && !self.main.is_null() {
            SetTimer(self.main, TIMER_UI, 500, None);
            self.timer_active = true;
            self.theme_polls = 0;
        }
    }

    pub unsafe fn stop_timer(&mut self) {
        if self.timer_active && !self.main.is_null() {
            KillTimer(self.main, TIMER_UI);
        }
        self.timer_active = false;
    }

    pub unsafe fn show_main(&mut self) {
        if self.main.is_null() {
            return;
        }
        ShowWindow(self.main, SW_SHOWNORMAL_I);
        SetForegroundWindow(self.main);
        self.ensure_timer();
        self.refresh_views();
        InvalidateRect(self.main, null(), 1);
        UpdateWindow(self.main);
        SetFocus(self.main);
    }

    pub unsafe fn hide_main(&mut self) {
        dialogs::close_all(self);
        ShowWindow(self.main, SW_HIDE_I);
        self.stop_timer();
    }

    pub unsafe fn refresh_views(&mut self) {
        self.update_tray();
        if self.main.is_null() {
            return;
        }
        // Copy the values out of the shared state first and release the lock
        // before touching window handles. SetWindowTextW/ShowWindow can
        // dispatch WM_PAINT synchronously, and paint_main_content also takes
        // this lock; holding it across a Win32 call deadlocks the UI thread.
        let (toggle, banner) = {
            let sh = lock_shared(&self.shared);
            let toggle = if sh.state.settings.paused || sh.state.status == AppStatus::Paused {
                "继续自动登录"
            } else {
                "暂停自动登录"
            };
            let banner = banner_for(&sh.state);
            (toggle, banner)
        };
        let h = dialogs::child(self.main, IDC_MAIN_TOGGLE);
        if !h.is_null() {
            set_text(h, toggle);
        }
        // A resumed account leaves the paused button immediately even if
        // the worker has not finished its next check yet.
        let b = dialogs::child(self.main, IDC_BANNER);
        if !b.is_null() {
            if let Some(bn) = &banner {
                set_text(b, bn.action);
                ShowWindow(b, SW_SHOW_I);
            } else {
                ShowWindow(b, SW_HIDE_I);
            }
        }
        // The action row moves down when an actionable banner is present.
        // Lay out before painting so a state change never flashes stale geometry.
        layout_main_controls();
        if IsWindowVisible(self.main) != 0 {
            // Countdown and state text are painted directly. Repaint now so a
            // save/resume/check is reflected without waiting for the next tick.
            InvalidateRect(self.main, null(), 1);
            UpdateWindow(self.main);
        }
        dialogs::refresh_data_window(self);
    }

    pub unsafe fn on_tick(&mut self) {
        if self.main.is_null() || IsWindowVisible(self.main) == 0 {
            return;
        }
        let text = {
            let sh = lock_shared(&self.shared);
            countdown_text(&sh.state, now_ms())
        };
        if text != self.last_countdown {
            self.last_countdown = text;
            let r = scaled_rect(RECT {
                left: 360,
                top: 18,
                right: 950,
                bottom: 62,
            });
            InvalidateRect(self.main, &r, 0);
        }
        self.theme_polls = self.theme_polls.wrapping_add(1);
        if self.theme_polls % 4 == 0 {
            let dark = platform::is_dark_theme();
            if dark != self.dark {
                self.dark = dark;
                let old_brushes = [self.ctl_brush, self.bg_brush, self.log_brush];
                let p = palette(dark);
                self.ctl_brush = CreateSolidBrush(p.input_bg);
                self.bg_brush = CreateSolidBrush(p.bg);
                self.log_brush = CreateSolidBrush(p.log_bg);
                // InvalidateRect on the frame alone does not redraw child controls,
                // which would leave owner-drawn buttons in the old palette until
                // hovered. Redraw the frame and every child immediately.
                const RDW_FLAGS: u32 = 0x0001 | 0x0004 | 0x0080 | 0x0100; // INVALIDATE|ERASE|ALLCHILDREN|UPDATENOW
                apply_title_theme(self.main, dark);
                RedrawWindow(self.main, null(), null_mut(), RDW_FLAGS);
                if IsWindow(self.settings) != 0 {
                    apply_title_theme(self.settings, dark);
                    RedrawWindow(self.settings, null(), null_mut(), RDW_FLAGS);
                }
                if IsWindow(self.account) != 0 {
                    apply_title_theme(self.account, dark);
                    RedrawWindow(self.account, null(), null_mut(), RDW_FLAGS);
                }
                if IsWindow(self.data) != 0 {
                    apply_title_theme(self.data, dark);
                    dialogs::data::apply_log_theme(self.data, dark);
                    RedrawWindow(self.data, null(), null_mut(), RDW_FLAGS);
                }
                // Child controls now request the fresh brushes; the previous
                // ones are no longer in use by any paint cycle.
                for b in old_brushes {
                    if !b.is_null() {
                        DeleteObject(b as HGDIOBJ);
                    }
                }
            }
        }
    }

    pub unsafe fn cleanup(&mut self) {
        self.stop_timer();
        if self.tray_added {
            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = self.main;
            nid.uID = 1;
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            self.tray_added = false;
        }
        if !self.tray_icon.is_null() {
            DestroyIcon(self.tray_icon);
            self.tray_icon = null_mut();
        }
        let old_big = APP_ICON_BIG;
        let old_small = APP_ICON_SMALL;
        if !old_big.is_null() {
            DestroyIcon(old_big);
        }
        if !old_small.is_null() && old_small != old_big {
            DestroyIcon(old_small);
        }
        APP_ICON_BIG = null_mut();
        APP_ICON_SMALL = null_mut();
        for f in [self.ctl_font, self.mono_font] {
            if !f.is_null() {
                DeleteObject(f as HGDIOBJ);
            }
        }
        self.ctl_font = null_mut();
        self.mono_font = null_mut();
        for b in [self.ctl_brush, self.bg_brush, self.log_brush] {
            if !b.is_null() {
                DeleteObject(b as HGDIOBJ);
            }
        }
        self.ctl_brush = null_mut();
        self.bg_brush = null_mut();
        self.log_brush = null_mut();
    }
}

pub fn fill_fixed<const N: usize>(dest: &mut [u16; N], text: &str) {
    dest.fill(0);
    let take = text.chars().take(N.saturating_sub(1));
    for (i, c) in take.enumerate() {
        let mut buf = [0u16; 2];
        for u in c.encode_utf16(&mut buf) {
            if i < N.saturating_sub(1) {
                dest[i] = *u;
            }
        }
        // The loop index above is per-character; multi-unit characters are
        // handled below by rebuilding the encoded string.
        let _ = i;
        break;
    }
    // Simpler and correct for surrogate pairs: encode, then truncate on a
    // UTF-16 boundary while leaving the final NUL in place.
    dest.fill(0);
    let units: Vec<u16> = text.encode_utf16().collect();
    let max = N.saturating_sub(1);
    let mut count = units.len().min(max);
    if count < units.len() && count > 0 && (0xD800..=0xDBFF).contains(&units[count - 1]) {
        count -= 1;
    }
    dest[..count].copy_from_slice(&units[..count]);
}

pub fn tray_style(status: AppStatus) -> (u32, u8, i32) {
    match status {
        AppStatus::Connected => (0x16A36A, 1, 1),
        AppStatus::Starting => (0x2563EB, 0, 2),
        AppStatus::Authenticating => (0x2563EB, 0, 3),
        AppStatus::Retrying => (0xD97706, 2, 4),
        AppStatus::Paused => (0xD97706, 3, 5),
        AppStatus::NeedsAccount => (0x64748B, 0, 6),
        AppStatus::NotCampus => (0x64748B, 2, 7),
        AppStatus::Offline => (0xDC2626, 2, 8),
        AppStatus::NightOffline => (0x7C3AED, 0, 9),
        AppStatus::QueryFailed => (0x7C3AED, 2, 10),
        AppStatus::PasswordRejected => (0xEA580C, 2, 11),
    }
}

fn alpha_pixel(rgb: u32, alpha: u8) -> u32 {
    let r = (rgb >> 16) & 0xFF;
    let g = (rgb >> 8) & 0xFF;
    let b = rgb & 0xFF;
    ((alpha as u32) << 24) | (r << 16) | (g << 8) | b
}

fn dist_segment(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    let t = if len2 <= f32::EPSILON {
        0.0
    } else {
        (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0)
    };
    let qx = x1 + t * dx;
    let qy = y1 + t * dy;
    ((px - qx).powi(2) + (py - qy).powi(2)).sqrt()
}

/// Build a 32-pixel RGBA tray icon entirely at runtime (colored status dot +
/// simple white glyph). No bitmap or icon resources are needed.
pub unsafe fn make_tray_icon(rgb: u32, glyph: u8) -> HICON {
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = 32;
    bmi.bmiHeader.biHeight = -32;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = 0; // BI_RGB
    bmi.bmiHeader.biSizeImage = 32 * 32 * 4;
    let mut bits: *mut std::ffi::c_void = null_mut();
    let screen = GetDC(null_mut());
    let color: HBITMAP = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    ReleaseDC(null_mut(), screen);
    if color.is_null() || bits.is_null() {
        return null_mut();
    }
    let px = bits as *mut u32;
    let mut mask = [0u8; 128];
    for y in 0..32i32 {
        for x in 0..32i32 {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = fx - 15.5;
            let dy = fy - 15.5;
            let inside = dx * dx + dy * dy <= 14.2 * 14.2;
            let mut p = if inside { alpha_pixel(rgb, 255) } else { 0 };
            let white = 0xFFFFFFFFu32;
            if inside {
                let g = match glyph {
                    1 => {
                        dist_segment(fx, fy, 8.0, 16.5, 13.5, 21.0) <= 2.2
                            || dist_segment(fx, fy, 13.5, 21.0, 24.0, 10.5) <= 2.2
                    }
                    2 => {
                        (fy >= 7.5 && fy <= 19.0 && (fx - 16.0).abs() <= 2.0)
                            || ((fx - 16.0).powi(2) + (fy - 23.0).powi(2) <= 2.4 * 2.4)
                    }
                    3 => {
                        ((fx - 11.6).abs() <= 2.1 || (fx - 20.4).abs() <= 2.1)
                            && fy >= 8.5
                            && fy <= 23.5
                    }
                    _ => (fx - 16.0).powi(2) + (fy - 16.0).powi(2) <= 4.2 * 4.2,
                };
                if g {
                    p = white;
                }
            }
            *px.add((y * 32 + x) as usize) = p;
            if p == 0 {
                mask[(y as usize) * 4 + (x as usize) / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    let hmask = CreateBitmap(32, 32, 1, 1, mask.as_ptr() as *const std::ffi::c_void);
    if hmask.is_null() {
        DeleteObject(color as HGDIOBJ);
        return null_mut();
    }
    let mut ii: ICONINFO = std::mem::zeroed();
    ii.fIcon = 1;
    ii.hbmMask = hmask;
    ii.hbmColor = color;
    let icon = CreateIconIndirect(&ii);
    DeleteObject(hmask as HGDIOBJ);
    DeleteObject(color as HGDIOBJ);
    icon
}

pub unsafe fn apply_title_theme(hwnd: HWND, dark: bool) {
    if hwnd.is_null() {
        return;
    }
    let v: u32 = if dark { 1 } else { 0 };
    let _ = DwmSetWindowAttribute(hwnd, 20, &v as *const u32 as *const std::ffi::c_void, 4);
}

pub fn on_state_changed() {
    let raw = MAIN_HWND.load(Ordering::Acquire);
    if raw != 0 {
        // Posting is thread-safe and does not touch the UI-owned `Ui` value.
        unsafe {
            PostMessageW(raw as HWND, WM_STATE_CHANGED, 0, 0);
        }
    }
}

pub fn notify_balloon(title: &str, body: &str) -> bool {
    let raw = MAIN_HWND.load(Ordering::Acquire);
    if raw == 0 {
        return false;
    }
    // The worker never dereferences `UI`. Ownership of the text is transferred
    // to the UI thread through the message queue; if posting fails, reclaim it.
    let payload = Box::into_raw(Box::new((title.to_string(), body.to_string())));
    let posted = unsafe { PostMessageW(raw as HWND, WM_NOTIFY_BALLOON, 0, payload as isize as LPARAM) };
    if posted == 0 {
        unsafe {
            drop(Box::from_raw(payload));
        }
        false
    } else {
        true
    }
}

pub unsafe fn draw_owner_button(dis: *const DRAWITEMSTRUCT) -> LRESULT {
    if dis.is_null() {
        return 0;
    }
    let d = &*dis;
    if d.CtlID as usize == dialogs::IDC_LOG_VIEW {
        return 0;
    }
    if d.CtlType != ODT_BUTTON {
        return 0;
    }
    if dialogs::is_checkbox_id(d.CtlID as usize) {
        return draw_owner_checkbox(d);
    }
    let ui = ui_ref();
    let p = palette(ui.dark);
    let id = d.CtlID as usize;
    let hdc = d.hDC;
    let rc = d.rcItem;
    let (parent_bg, paused) = if id == IDC_BANNER || id == IDC_MAIN_CHECK || id == IDC_MAIN_TOGGLE {
        let sh = lock_shared(&ui.shared);
        let paused = sh.state.settings.paused || sh.state.status == AppStatus::Paused;
        let bg = if id == IDC_BANNER {
            banner_for(&sh.state)
                .map(|b| banner_bg(&p, b.tone))
                .unwrap_or(p.soft)
        } else {
            p.bg
        };
        (bg, paused)
    } else {
        (p.bg, false)
    };
    fill_rect(hdc, &rc, parent_bg);
    let disabled = d.itemState & ODS_DISABLED != 0;
    let pressed = d.itemState & ODS_SELECTED != 0;
    let focused = d.itemState & ODS_FOCUS != 0;
    let primary = match id {
        IDC_MAIN_CHECK => !paused,
        IDC_MAIN_TOGGLE => paused,
        _ => is_primary_button(id),
    };
    let danger = is_danger_button(id);
    let ghost = is_ghost_button(id);
    let (mut bg, mut fg, border, draw_border) = if disabled {
        (p.disabled_bg, p.disabled_text, p.disabled_bg, false)
    } else if primary {
        let fill = if pressed {
            p.accent_pressed
        } else {
            p.primary_fill
        };
        (fill, p.on_primary, fill, false)
    } else if danger {
        (parent_bg, p.danger, parent_bg, false)
    } else if ghost {
        (parent_bg, p.secondary, parent_bg, false)
    } else {
        (p.card, p.text, p.border_strong, true)
    };
    let u = px(1).max(1);
    let r = RECT {
        left: rc.left + u,
        top: rc.top + u,
        right: rc.right - u,
        bottom: rc.bottom - u,
    };
    let radius = px(10);
    if pressed && !disabled && !primary {
        if danger {
            bg = p.danger_bg;
        } else if ghost {
            bg = p.soft;
            fg = p.text;
        } else {
            bg = p.track;
        }
    }
    if !disabled && (primary || ghost || danger || draw_border) {
        fill_round(hdc, &r, radius, bg);
    }
    if draw_border && !disabled {
        stroke_round(hdc, &r, radius, border, px(1).max(1));
    }
    if focused && !disabled {
        let inset = px(2);
        let rf = RECT {
            left: r.left + inset,
            top: r.top + inset,
            right: r.right - inset,
            bottom: r.bottom - inset,
        };
        stroke_round(
            hdc,
            &rf,
            (radius - inset).max(2),
            if primary { p.on_primary } else { p.focus_ring },
            px(2).max(1),
        );
    }
    let text = get_text(d.hwndItem);
    let font = create_font_raw(dip_px_at(15, ui.dpi), if primary { 700 } else { 400 }, SANS);
    let pad = px(if ghost { 8 } else { 16 });
    let shift = if pressed && primary { px(1) } else { 0 };
    let tr = RECT {
        left: r.left + pad,
        top: r.top + shift,
        right: r.right - pad,
        bottom: r.bottom + shift,
    };
    draw_text(
        hdc,
        &text,
        &tr,
        font,
        fg,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    DeleteObject(font as HGDIOBJ);
    1
}

/// Theme-aware checkbox. BS_OWNERDRAW does not change BM_GETCHECK itself, so
/// the owning dialog toggles the button on BN_CLICKED before dispatching.
unsafe fn draw_owner_checkbox(d: &DRAWITEMSTRUCT) -> LRESULT {
    let ui = ui_ref();
    let p = palette(ui.dark);
    let id = d.CtlID as usize;
    let hdc = d.hDC;
    let rc = d.rcItem;
    let bg = if id == dialogs::IDC_ACC_SHOW {
        p.bg
    } else {
        p.card
    };
    fill_rect(hdc, &rc, bg);
    let disabled = d.itemState & ODS_DISABLED != 0;
    let focused = d.itemState & ODS_FOCUS != 0;
    let checked = is_checked(d.hwndItem);
    let box_px = px(18);
    let bx = rc.left + px(4);
    let by = rc.top + (rc.bottom - rc.top - box_px) / 2;
    let br = RECT {
        left: bx,
        top: by,
        right: bx + box_px,
        bottom: by + box_px,
    };
    if checked {
        let fill = if disabled {
            p.disabled_text
        } else {
            p.primary_fill
        };
        fill_round(hdc, &br, px(5), fill);
        let pen = CreatePen(
            PS_SOLID,
            px(2).max(2),
            if disabled {
                p.disabled_bg
            } else {
                p.on_primary
            },
        );
        let old_pen = SelectObject(hdc, pen as HGDIOBJ);
        let pts = [
            POINT {
                x: bx + box_px * 24 / 100,
                y: by + box_px * 52 / 100,
            },
            POINT {
                x: bx + box_px * 43 / 100,
                y: by + box_px * 71 / 100,
            },
            POINT {
                x: bx + box_px * 77 / 100,
                y: by + box_px * 32 / 100,
            },
        ];
        Polyline(hdc, pts.as_ptr(), 3);
        SelectObject(hdc, old_pen);
        DeleteObject(pen as HGDIOBJ);
    } else if disabled {
        fill_round(hdc, &br, px(5), p.disabled_bg);
    } else {
        fill_round(hdc, &br, px(5), p.input_bg);
        stroke_round(hdc, &br, px(5), p.border_strong, px(1).max(1));
    }
    let text = get_text(d.hwndItem);
    let font = create_font_raw(dip_px_at(14, ui.dpi), 400, SANS);
    let tr = RECT {
        left: bx + box_px + px(9),
        top: rc.top,
        right: rc.right - px(4),
        bottom: rc.bottom,
    };
    draw_text(
        hdc,
        &text,
        &tr,
        font,
        if disabled { p.disabled_text } else { p.text },
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    DeleteObject(font as HGDIOBJ);
    if focused && !disabled {
        let fr = RECT {
            left: bx - px(2),
            top: by - px(2),
            right: rc.right - px(2),
            bottom: rc.bottom + px(1),
        };
        let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH) as HGDIOBJ);
        let pen = CreatePen(PS_SOLID, px(1).max(1), p.focus_ring);
        let old_pen = SelectObject(hdc, pen as HGDIOBJ);
        RoundRect(hdc, fr.left, fr.top, fr.right, fr.bottom, px(8), px(8));
        SelectObject(hdc, old_pen);
        SelectObject(hdc, old_brush);
        DeleteObject(pen as HGDIOBJ);
    }
    1
}

pub unsafe fn run(show_window: bool) -> Result<(), String> {
    let (shared, notes) = crate::engine::initialize_shared();
    let trace_paths = lock_shared(&shared).paths.clone();
    {
        let paths = lock_shared(&shared).paths.clone();
        for n in notes {
            log_line(&paths, "WARN", &n);
        }
    }
    let hinst = GetModuleHandleW(null());
    let main_cls = wide("STULinkMainWindow");
    let dialog_cls = wide("STULinkDialog");
    let cursor = LoadCursorW(null_mut(), 32512 as *const u16);
    load_app_icons();
    let app_icon = APP_ICON_BIG;
    let wc = WNDCLASSW {
        style: 0x0001 | 0x0002,
        lpfnWndProc: Some(main_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: app_icon,
        hCursor: cursor,
        hbrBackground: null_mut(),
        lpszMenuName: null(),
        lpszClassName: main_cls.as_ptr(),
    };
    RegisterClassW(&wc);
    let wc2 = WNDCLASSW {
        lpszClassName: dialog_cls.as_ptr(),
        lpfnWndProc: Some(dialogs::dialog_proc),
        ..wc
    };
    RegisterClassW(&wc2);

    let ui_ptr = Box::into_raw(Box::new(Ui::new(shared.clone(), hinst)));
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_CLIPCHILDREN;
    let ui_dpi = { (*ui_ptr).dpi };
    let mut wr = RECT {
        left: 0,
        top: 0,
        right: dip_px_at(MAIN_W, ui_dpi),
        bottom: dip_px_at(MAIN_H, ui_dpi),
    };
    AdjustWindowRectEx(&mut wr, style, 0, 0);
    let ww = wr.right - wr.left;
    let wh = wr.bottom - wr.top;
    let mut work: RECT = std::mem::zeroed();
    SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut work as *mut RECT as *mut std::ffi::c_void,
        0,
    );
    let sw = if work.right > work.left {
        work.right - work.left
    } else {
        GetSystemMetrics(SM_CXSCREEN)
    };
    let sh = if work.bottom > work.top {
        work.bottom - work.top
    } else {
        GetSystemMetrics(SM_CYSCREEN)
    };
    let ox = if work.right > work.left { work.left } else { 0 };
    let oy = if work.bottom > work.top { work.top } else { 0 };
    let x = ox + ((sw - ww) / 2).max(0);
    let y = oy + ((sh - wh) / 2).max(0);
    let title = wide("STULink — 校园网自动认证与流量");
    // WM_CREATE is delivered synchronously inside CreateWindowExW, and
    // create_main_controls needs the Ui instance, so publish it first.
    UI = ui_ptr;
    log_line(&trace_paths, "INFO", "界面初始化：正在创建主窗口");
    let hwnd = CreateWindowExW(
        0,
        main_cls.as_ptr(),
        title.as_ptr(),
        style,
        x,
        y,
        ww,
        wh,
        null_mut(),
        null_mut(),
        hinst,
        ui_ptr as *const std::ffi::c_void,
    );
    if hwnd.is_null() {
        UI = null_mut();
        drop(Box::from_raw(ui_ptr));
        return Err("无法创建 STULink 主窗口（CreateWindowExW 失败）".into());
    }
    apply_app_icons(hwnd);
    log_line(&trace_paths, "INFO", "界面初始化：主窗口已创建");
    if UI.is_null() {
        return Err("无法初始化 STULink 界面".into());
    }
    {
        let ui = ui_ref();
        ui.update_tray();
        log_line(&trace_paths, "INFO", "界面初始化：托盘首次刷新完成");
        apply_title_theme(hwnd, ui.dark);
        if show_window {
            log_line(&trace_paths, "INFO", "界面初始化：正在显示主面板");
            ui.show_main();
            log_line(&trace_paths, "INFO", "界面初始化：主面板已显示");
        }
    }
    let worker = match crate::engine::spawn_worker(&shared) {
        Ok(h) => h,
        Err(e) => {
            {
                let ui = ui_ref();
                ui.cleanup();
            }
            DestroyWindow(hwnd);
            UI = null_mut();
            drop(Box::from_raw(ui_ptr));
            return Err(e);
        }
    };
    log_line(
        &trace_paths,
        "INFO",
        "界面初始化：后台巡检线程已启动，进入消息循环",
    );
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    crate::engine::shutdown_worker(&shared, Some(worker));
    {
        let ui = ui_ref();
        ui.cleanup();
    }
    UI = null_mut();
    drop(Box::from_raw(ui_ptr));
    Ok(())
}

pub unsafe fn show_tray_menu(ui: &mut Ui) {
    let menu = CreatePopupMenu();
    if menu.is_null() {
        return;
    }
    let paused = {
        let sh = lock_shared(&ui.shared);
        sh.state.settings.paused || sh.state.status == AppStatus::Paused
    };
    let items: [(usize, String); 8] = [
        (CMD_SHOW, "打开面板".into()),
        (CMD_CHECK, "立即检查".into()),
        (
            CMD_TOGGLE,
            if paused {
                "继续自动登录".into()
            } else {
                "暂停自动登录".into()
            },
        ),
        (CMD_PORTAL, "上网认证官网".into()),
        (CMD_DATA, "数据与日志".into()),
        (CMD_SETTINGS, "设置".into()),
        (0, String::new()),
        (CMD_EXIT, "退出".into()),
    ];
    for (id, label) in items {
        if id == 0 {
            AppendMenuW(menu, 0x00000800, 0, null());
        } else {
            let w = wide(&label);
            AppendMenuW(menu, 0x00000000, id, w.as_ptr());
        }
    }
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    SetForegroundWindow(ui.main);
    let cmd = TrackPopupMenu(
        menu,
        0x0100 | 0x0002 | 0x0020,
        pt.x,
        pt.y,
        0,
        ui.main,
        null(),
    ); // TPM_RETURNCMD|TPM_RIGHTBUTTON|TPM_BOTTOMALIGN
    PostMessageW(ui.main, 0, 0, 0);
    // The menu command is delivered here synchronously by TrackPopupMenu's
    // return value; route it through the same handler as tray callbacks/menu
    // WM_COMMAND so there is one code path.
    if cmd != 0 {
        dispatch_command(ui, cmd as usize);
    }
}

pub unsafe fn dispatch_command(ui: &mut Ui, id: usize) {
    match id {
        CMD_SHOW => ui.show_main(),
        CMD_CHECK | IDC_MAIN_CHECK => do_check(ui),
        CMD_TOGGLE | IDC_MAIN_TOGGLE => do_toggle(ui),
        IDC_MAIN_ACCOUNT => dialogs::open_account(ui),
        CMD_DATA | IDC_MAIN_DATA => dialogs::open_data(ui),
        CMD_SETTINGS | IDC_MAIN_SETTINGS => dialogs::open_settings(ui),
        CMD_PORTAL | IDC_MAIN_PORTAL => do_portal(ui),
        IDC_BANNER => {
            let action_id = {
                let sh = lock_shared(&ui.shared);
                banner_for(&sh.state).map(|b| b.action_id)
            };
            if let Some(a) = action_id {
                dispatch_command(ui, a);
            }
        }
        CMD_EXIT => exit_app(ui),
        _ => {}
    }
}

pub unsafe fn do_portal(ui: &mut Ui) {
    match platform::open_portal() {
        Ok(()) => {
            let paths = lock_shared(&ui.shared).paths.clone();
            log_line(
                &paths,
                "INFO",
                "打开认证官网：已调用系统默认浏览器打开 http://1.1.1.2/",
            );
        }
        Err(e) => {
            message_box(
                ui.main,
                &format!("无法打开系统默认浏览器：{}", e),
                "STULink",
                0x30,
            );
        }
    }
}

pub unsafe fn do_check(ui: &mut Ui) {
    let (has_account, paused, password_rejected) = {
        let sh = lock_shared(&ui.shared);
        (
            sh.state.has_account,
            sh.state.settings.paused || sh.state.status == AppStatus::Paused,
            sh.state.status == AppStatus::PasswordRejected,
        )
    };
    if !has_account {
        message_box(
            ui.main,
            "还没有保存校园网账号。\n\n请先在“账号与密码”中填写学号和密码，然后再点“立即检查”。",
            "STULink · 需要先填写账号",
            0x40,
        );
        dialogs::open_account(ui);
        return;
    }
    if password_rejected {
        message_box(
            ui.main,
            "门户已拒绝当前密码，自动重试与立即检查都已停止，不会继续提交凭据。\n\n请在“账号与密码”中更新密码；保存后会解除限制并立即重试。",
            "STULink · 密码被门户拒绝",
            0x30,
        );
        dialogs::open_account(ui);
        return;
    }
    if paused {
        let sh = lock_shared(&ui.shared);
        if sh.state.auto_paused_until_ms.is_some()
            && sh.state.auto_paused_until_ms.unwrap_or(0) > now_ms()
        {
            drop(sh);
            let r = message_box(
                ui.main,
                "自动登录目前处于暂停状态（包括自动暂停）。\n\n是否继续自动登录并立即检查？",
                "STULink · 继续自动登录",
                0x24, // MB_YESNO | MB_ICONQUESTION
            );
            if r == 6 {
                resume_and_check(ui);
            }
        } else {
            drop(sh);
            message_box(
                ui.main,
                "自动登录已暂停。请点击“继续自动登录”，恢复后即可立即检查。",
                "STULink · 自动登录已暂停",
                0x40,
            );
        }
        return;
    }
    let paths = lock_shared(&ui.shared).paths.clone();
    log_line(
        &paths,
        "INFO",
        "用户操作：立即检查（跳过等待，进入下一次巡检）",
    );
    request_check(&ui.shared);
    InvalidateRect(ui.main, null(), 1);
}

pub unsafe fn do_toggle(ui: &mut Ui) {
    let paused = {
        let sh = lock_shared(&ui.shared);
        sh.state.settings.paused || sh.state.status == AppStatus::Paused
    };
    if paused {
        resume_and_check(ui);
    } else {
        pause_auto(ui);
    }
}

pub unsafe fn pause_auto(ui: &mut Ui) {
    let paths = {
        let mut sh = lock_shared(&ui.shared);
        if sh.state.settings.paused {
            return;
        }
        sh.state.settings.paused = true;
        if let Err(e) = crate::storage::save_settings(&sh.paths, &sh.state.settings) {
            log_line(&sh.paths, "ERROR", &format!("保存暂停状态失败：{}", e));
        }
        sh.state.status = AppStatus::Paused;
        sh.state.detail = "自动登录已暂停。点击“继续自动登录”恢复巡检。".into();
        sh.state.next_check_ms = None;
        sh.state.auto_paused_until_ms = None;
        sh.control_epoch = sh.control_epoch.wrapping_add(1);
        sh.paths.clone()
    };
    log_line(
        &paths,
        "INFO",
        "用户操作：暂停自动登录（不再进行任何自动认证）",
    );
    crate::engine::wake_worker(&ui.shared);
    ui.refresh_views();
}

pub unsafe fn resume_and_check(ui: &mut Ui) {
    let (has_account, paths) = {
        let mut sh = lock_shared(&ui.shared);
        sh.state.settings.paused = false;
        if let Err(e) = crate::storage::save_settings(&sh.paths, &sh.state.settings) {
            log_line(&sh.paths, "ERROR", &format!("保存恢复状态失败：{}", e));
        }
        sh.state.auto_paused_until_ms = None;
        if sh.state.has_account && !sh.state.password_rejected {
            sh.state.status = AppStatus::Starting;
            sh.state.detail = "已恢复自动登录，正在立即检查…".into();
        }
        (sh.state.has_account, sh.paths.clone())
    };
    if !has_account {
        log_line(
            &paths,
            "INFO",
            "用户操作：继续自动登录（尚未保存账号，等待填写账号）",
        );
        ui.refresh_views();
        dialogs::open_account(ui);
        return;
    }
    log_line(
        &paths,
        "INFO",
        "用户操作：继续自动登录并重置失败计数、立即检查",
    );
    request_reset_and_check(&ui.shared);
    ui.refresh_views();
}

pub unsafe fn exit_app(ui: &mut Ui) {
    if ui.exiting {
        return;
    }
    ui.exiting = true;
    {
        let mut sh = lock_shared(&ui.shared);
        sh.shutting_down = true;
    }
    let paths = lock_shared(&ui.shared).paths.clone();
    log_line(
        &paths,
        "INFO",
        "用户操作：退出 STULink（结束后台巡检与托盘）",
    );
    dialogs::close_all(ui);
    ui.cleanup();
    DestroyWindow(ui.main);
}

// ---------------------------------------------------------------------------
// Main window: painting, charts and window procedure
// ---------------------------------------------------------------------------

pub fn banner_bg(p: &Palette, tone: Tone) -> u32 {
    match tone {
        Tone::Info => p.soft,
        Tone::Warn => p.warn_bg,
        Tone::Danger => p.danger_bg,
    }
}

pub fn banner_fg(p: &Palette, tone: Tone) -> u32 {
    match tone {
        Tone::Info => p.accent,
        Tone::Warn => p.warn,
        Tone::Danger => p.danger,
    }
}

/// Foreground / translucent-tint pair for the status capsule. Only states
/// that need the user's attention use the warning or danger hues.
pub fn status_colors(p: &Palette, state: &AppState) -> (u32, u32) {
    match state.status {
        AppStatus::Connected => (p.ok, p.ok_bg),
        AppStatus::Starting | AppStatus::Authenticating | AppStatus::NightOffline => {
            (p.accent, p.soft)
        }
        AppStatus::Retrying | AppStatus::NotCampus => (p.warn, p.warn_bg),
        AppStatus::Paused => {
            if state.settings.paused {
                (p.secondary, p.track)
            } else {
                (p.warn, p.warn_bg)
            }
        }
        AppStatus::NeedsAccount => (p.secondary, p.track),
        AppStatus::Offline | AppStatus::QueryFailed | AppStatus::PasswordRejected => {
            (p.danger, p.danger_bg)
        }
    }
}

fn rounded_rect_path(r: &RECT, radius: i32) -> Vec<POINT> {
    let rad = radius
        .min((r.right - r.left) / 2)
        .min((r.bottom - r.top) / 2)
        .max(0);
    if rad <= 0 {
        return vec![
            POINT {
                x: r.left,
                y: r.top,
            },
            POINT {
                x: r.right,
                y: r.top,
            },
            POINT {
                x: r.right,
                y: r.bottom,
            },
            POINT {
                x: r.left,
                y: r.bottom,
            },
        ];
    }
    let seg = 5;
    let corners = [
        (r.right - rad, r.top + rad, -90.0),
        (r.right - rad, r.bottom - rad, 0.0),
        (r.left + rad, r.bottom - rad, 90.0),
        (r.left + rad, r.top + rad, 180.0),
    ];
    let mut pts = Vec::with_capacity(4 * (seg + 1));
    for (cx, cy, start) in corners {
        for i in 0..=seg {
            let a = (start + 90.0 * i as f32 / seg as f32).to_radians();
            pts.push(POINT {
                x: cx + (a.cos() * rad as f32).round() as i32,
                y: cy + (a.sin() * rad as f32).round() as i32,
            });
        }
    }
    pts
}

unsafe fn fill_poly(hdc: HDC, pts: &[POINT], color: u32) {
    if pts.len() < 3 {
        return;
    }
    let brush = CreateSolidBrush(color);
    let old = SelectObject(hdc, brush);
    let old_pen = SelectObject(hdc, GetStockObject(NULL_PEN));
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
    SelectObject(hdc, old_pen);
    SelectObject(hdc, old);
    DeleteObject(brush as HGDIOBJ);
}

unsafe fn stroke_poly(hdc: HDC, pts: &[POINT], color: u32, width: i32) {
    if pts.len() < 2 {
        return;
    }
    let pen = CreatePen(PS_SOLID, width, color);
    let old = SelectObject(hdc, pen);
    let old_brush = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    Polyline(hdc, pts.as_ptr(), pts.len() as i32);
    SelectObject(hdc, old_brush);
    SelectObject(hdc, old);
    DeleteObject(pen as HGDIOBJ);
}

/// Native rounded-rectangle painting without GDI+. Edges and radii follow the
/// current mapping mode, so the same code renders crisply at every DPI.
unsafe fn fill_round_aa(hdc: HDC, r: &RECT, radius: i32, color: u32) {
    fill_poly(hdc, &rounded_rect_path(r, radius), color);
}

unsafe fn stroke_round_aa(hdc: HDC, r: &RECT, radius: i32, color: u32, width: i32) {
    let mut pts = rounded_rect_path(r, radius);
    if let Some(first) = pts.first().copied() {
        pts.push(first);
    }
    stroke_poly(hdc, &pts, color, width);
}

struct ChartData {
    dates: Vec<NaiveDate>,
    values: Vec<Option<u64>>,
    total: u64,
    active: usize,
    selected: usize,
}

fn build_chart(state: &AppState, today: NaiveDate, week: bool, selected: usize) -> ChartData {
    let dates = if week {
        week_dates(today)
    } else {
        month_dates(today.year(), today.month())
    };
    let mut values = Vec::with_capacity(dates.len());
    let mut total = 0u64;
    let mut active = 0usize;
    for d in &dates {
        let key = d.format("%Y-%m-%d").to_string();
        match state.history.daily.get(&key) {
            Some(rec) => {
                values.push(Some(rec.used_bytes));
                total = total.saturating_add(rec.used_bytes);
                active += 1;
            }
            None => values.push(None),
        }
    }
    let sel = selected.min(dates.len().saturating_sub(1));
    ChartData {
        dates,
        values,
        total,
        active,
        selected: sel,
    }
}

/// A hollow dot marks a day that has not been sampled. It is deliberately
/// distinct from the solid two-pixel mark used for a genuine sampled zero.
unsafe fn draw_no_sample_marker(hdc: HDC, center_x: i32, cy: i32, color: u32) {
    let pen = CreatePen(PS_SOLID, 1, color);
    let oldp = SelectObject(hdc, pen);
    let oldb = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    Ellipse(hdc, center_x - 3, cy - 3, center_x + 3, cy + 3);
    SelectObject(hdc, oldb);
    SelectObject(hdc, oldp);
    DeleteObject(pen as HGDIOBJ);
}

/// Interaction hint and legend shared by the populated and empty charts.
unsafe fn draw_chart_footer(
    hdc: HDC,
    fonts: &Fonts,
    p: &Palette,
    data: &ChartData,
    today: NaiveDate,
    card: (i32, i32, i32, i32),
) {
    let (x, y, w, h) = card;
    let hr = RECT {
        left: x + 24,
        top: y + h - 36,
        right: x + 210,
        bottom: y + h - 18,
    };
    draw_text(
        hdc,
        "点选日期 · ← → 切换",
        &hr,
        fonts.f10,
        p.muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let has_zero = data.values.iter().flatten().any(|v| *v == 0);
    let has_missing = data
        .values
        .iter()
        .enumerate()
        .any(|(i, v)| v.is_none() && data.dates.get(i).map(|d| *d <= today).unwrap_or(false));
    let mut legend_parts = Vec::new();
    if has_zero {
        legend_parts.push("实心短条 = 已采样 0 B");
    }
    if has_missing {
        legend_parts.push("空心圆 = 无采样");
    }
    if !legend_parts.is_empty() {
        let legend = legend_parts.join("   ");
        let lr = RECT {
            left: x + w - 300,
            top: y + h - 36,
            right: x + w - 24,
            bottom: y + h - 18,
        };
        draw_text(
            hdc,
            &legend,
            &lr,
            fonts.f9,
            p.muted,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
        );
    }
}

/// Calm, centred empty state. When a period has no samples at all there is no
/// honest axis to show, so we omit the grid and fake-height bars entirely and
/// keep only the dated hollow markers along the bottom. The illustration and
/// copy form one centred stack, rather than a patch floating over a plot.
unsafe fn draw_chart_empty(
    hdc: HDC,
    fonts: &Fonts,
    p: &Palette,
    data: &ChartData,
    today: NaiveDate,
    card: (i32, i32, i32, i32),
    week: bool,
    sel: usize,
) {
    let (x, y, w, h) = card;
    let plot_left = x + PLOT_LEFT;
    let plot_right = x + w - PLOT_RIGHT;
    let plot_base = y + PLOT_BASE;
    let plot_w = (plot_right - plot_left).max(1);
    let n = data.dates.len().max(1);
    let slot = plot_w as f32 / n as f32;
    // Centre the whole empty-state stack on the *card* itself, not on the
    // plotting rectangle (which is shifted right by the Y-axis gutter).
    let cx = x + w / 2;
    let center_y = y + h / 2;

    // Small bar-chart illustration inside a soft circular badge. It is a UI
    // icon, not a preview of data.
    let icon_r = 20;
    let icon_cy = center_y - 30;
    let badge = RECT {
        left: cx - icon_r,
        top: icon_cy - icon_r,
        right: cx + icon_r,
        bottom: icon_cy + icon_r,
    };
    fill_round(hdc, &badge, icon_r, p.soft);
    stroke_round(hdc, &badge, icon_r, p.border, 1);
    let bars = [(-10i32, 8i32), (-2, 14), (6, 20)];
    let bar_bottom = icon_cy + 9;
    for (dx, bar_h) in bars {
        let bar = RECT {
            left: cx + dx,
            top: bar_bottom - bar_h,
            right: cx + dx + 5,
            bottom: bar_bottom,
        };
        fill_round(hdc, &bar, 2, p.accent);
    }

    let text_left = x + 24;
    let text_right = x + w - 24;
    let title = if week {
        "本周还没有用量记录"
    } else {
        "本月还没有用量记录"
    };
    draw_text(
        hdc,
        title,
        &RECT {
            left: text_left,
            top: center_y - 2,
            right: text_right,
            bottom: center_y + 22,
        },
        fonts.f13b,
        p.text,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text(
        hdc,
        "成功查询后，这里会自动记录每日用量",
        &RECT {
            left: text_left,
            top: center_y + 24,
            right: text_right,
            bottom: center_y + 46,
        },
        fonts.f11,
        p.muted,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // Only the dated baseline remains: hollow dots for past/today without a
    // sample, future dates left blank, exactly like the populated chart.
    for i in 0..n {
        let center = plot_left + (((i as f32 + 0.5) * slot).round() as i32);
        let date_i = data.dates[i];
        if date_i <= today {
            draw_no_sample_marker(hdc, center, plot_base - 10, p.chart_missing);
        }
        let day = date_i.day();
        let show_label = if week {
            true
        } else {
            matches!(day, 1 | 8 | 15 | 22 | 29)
        };
        if show_label {
            let text = if week {
                format!("周{}", crate::model::weekday_cn(i))
            } else {
                format!("{}", day)
            };
            let lr = RECT {
                left: center - 16,
                top: plot_base + 8,
                right: center + 16,
                bottom: plot_base + 26,
            };
            let active_label = if week {
                i == sel
            } else {
                day == data.dates[sel].day()
            };
            draw_text(
                hdc,
                &text,
                &lr,
                if active_label { fonts.f11b } else { fonts.f10 },
                if active_label { p.accent } else { p.muted },
                DT_CENTER | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }
    draw_chart_footer(hdc, fonts, p, data, today, card);
}

unsafe fn draw_chart(
    hdc: HDC,
    fonts: &Fonts,
    p: &Palette,
    state: &AppState,
    today: NaiveDate,
    card: (i32, i32, i32, i32),
    week: bool,
    selected: usize,
    focused: bool,
) {
    let (x, y, w, h) = card;
    let card_rect = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    fill_round(hdc, &card_rect, 16, p.card);
    stroke_round(
        hdc,
        &card_rect,
        16,
        if focused { p.border_strong } else { p.border },
        1,
    );
    let data = build_chart(state, today, week, selected);
    let sel = data.selected;
    let title = if week { "本周用量" } else { "本月用量" };
    let title_rect = RECT {
        left: x + 24,
        top: y + 18,
        right: x + 132,
        bottom: y + 44,
    };
    draw_text(
        hdc,
        title,
        &title_rect,
        fonts.f14b,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let summary = if data.active == 0 {
        "暂无采样记录".to_string()
    } else {
        let avg = (data.total as f64 / data.active as f64).round() as u64;
        format!(
            "合计 {} · 采样日均 {}",
            fmt_bytes(data.total),
            fmt_bytes(avg)
        )
    };
    let sum_rect = RECT {
        left: x + 140,
        top: y + 18,
        right: x + w - 24,
        bottom: y + 44,
    };
    draw_text(
        hdc,
        &summary,
        &sum_rect,
        fonts.f10,
        p.muted,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let date = data.dates.get(sel).copied().unwrap_or(today);
    let selected_value = data.values.get(sel).copied().flatten();
    let day_label = format!(
        "{}月{}日，周{}",
        date.month(),
        date.day(),
        crate::model::weekday_cn(date.weekday().num_days_from_monday() as usize)
    );
    // Quiet selected-day readout: no filled row, no border; hierarchy comes
    // from weight and color instead.
    let dot = RECT {
        left: x + 24,
        top: y + 65,
        right: x + 31,
        bottom: y + 72,
    };
    fill_round(
        hdc,
        &dot,
        4,
        if selected_value.is_some() {
            p.accent
        } else {
            p.chart_missing
        },
    );
    draw_text(
        hdc,
        &day_label,
        &RECT {
            left: x + 38,
            top: y + 55,
            right: x + 190,
            bottom: y + 81,
        },
        fonts.f11,
        p.secondary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let (value_text, value_color) = match selected_value {
        Some(v) => (fmt_bytes(v), p.text),
        None if date > today => ("尚未到来".to_string(), p.muted),
        None => ("无采样记录".to_string(), p.muted),
    };
    let val_rect = RECT {
        left: x + 150,
        top: y + 55,
        right: x + w - 24,
        bottom: y + 81,
    };
    draw_text(
        hdc,
        &value_text,
        &val_rect,
        if selected_value.is_some() {
            fonts.f14b
        } else {
            fonts.f11
        },
        value_color,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    // Plot geometry.
    let plot_left = x + PLOT_LEFT;
    let plot_right = x + w - PLOT_RIGHT;
    let plot_top = y + PLOT_TOP;
    let plot_base = y + PLOT_BASE;
    let plot_w = (plot_right - plot_left).max(1);
    let plot_h = (plot_base - plot_top).max(1);
    let n = data.dates.len().max(1);
    let slot = plot_w as f32 / n as f32;
    if data.active == 0 {
        draw_chart_empty(hdc, fonts, p, &data, today, card, week, sel);
        return;
    }
    let max_actual = data.values.iter().flatten().copied().max().unwrap_or(0);
    let nice_candidates = [
        1.0, 1.25, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 16.0, 20.0, 25.0, 32.0,
        40.0, 50.0, 64.0, 100.0,
    ];
    let ymax = if max_actual == 0 {
        1.0
    } else {
        // Step in binary units so axis labels rendered through fmt_bytes are
        // exact, familiar values (1.25 GB, 640 MB) instead of decimal-rounded
        // values that display as 1.16 GB.
        let unit = if max_actual >= 1_073_741_824 {
            1_073_741_824f64
        } else if max_actual >= 1_048_576 {
            1_048_576f64
        } else if max_actual >= 1024 {
            1024f64
        } else {
            1f64
        };
        let frac = max_actual as f64 / unit;
        let magnitude = unit;
        let next = nice_candidates
            .iter()
            .copied()
            .find(|c| *c > frac + 1e-9)
            .unwrap_or((frac * 1.25).ceil());
        next * magnitude
    };
    for (yy, val, grid_color) in [
        (plot_top, ymax, p.chart_grid),
        ((plot_top + plot_base) / 2, ymax / 2.0, p.chart_grid),
        (plot_base, 0.0, p.chart_baseline),
    ] {
        hline(hdc, plot_left, yy, plot_right, grid_color);
        let lr = RECT {
            left: x + 8,
            top: yy - 9,
            right: plot_left - 9,
            bottom: yy + 9,
        };
        let text = fmt_bytes(val.round() as u64);
        draw_text(
            hdc,
            &text,
            &lr,
            fonts.f9,
            p.muted,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    // Highlight only the selected column. It sits behind the bars and never
    // turns into a full-width strip.
    let col_left = plot_left + ((sel as f32 * slot).round() as i32) + 1;
    let col_right = plot_left + (((sel + 1) as f32 * slot).round() as i32) - 1;
    let col = RECT {
        left: col_left,
        top: plot_top - 4,
        right: col_right.max(col_left + 2),
        bottom: plot_base - 1,
    };
    fill_round(hdc, &col, if week { 8 } else { 4 }, p.chart_highlight);
    for i in 0..n {
        let center = plot_left + (((i as f32 + 0.5) * slot).round() as i32);
        let bar_w = if week { 24 } else { 8 };
        let date_i = data.dates[i];
        match data.values.get(i).copied().flatten() {
            Some(v) => {
                let bh = if v == 0 {
                    2
                } else {
                    (((v as f64 / ymax) * plot_h as f64).round() as i32).clamp(2, plot_h)
                };
                let color = if i == sel { p.chart_selected } else { p.bar };
                let bar = RECT {
                    left: center - bar_w / 2,
                    top: plot_base - bh,
                    right: center - bar_w / 2 + bar_w,
                    bottom: plot_base,
                };
                if bh <= 2 {
                    // A sampled zero is real data: a tiny solid mark, clearly
                    // different from the hollow "no sample" circle.
                    fill_round(hdc, &bar, 1, color);
                } else {
                    // Rounded top only: draw a rounded rect then square off its foot.
                    fill_round(hdc, &bar, if week { 5 } else { 2 }, color);
                    fill_rect(
                        hdc,
                        &RECT {
                            left: bar.left,
                            top: bar.bottom - 4,
                            right: bar.right,
                            bottom: bar.bottom,
                        },
                        color,
                    );
                }
            }
            None => {
                if date_i <= today {
                    // Dedicated no-sample marker; future dates stay blank.
                    draw_no_sample_marker(hdc, center, plot_base - 10, p.chart_missing);
                }
            }
        }
        let day = data.dates[i].day();
        let show_label = if week {
            true
        } else {
            matches!(day, 1 | 8 | 15 | 22 | 29)
        };
        if show_label {
            let text = if week {
                format!("周{}", crate::model::weekday_cn(i))
            } else {
                format!("{}", day)
            };
            let lr = RECT {
                left: center - 16,
                top: plot_base + 8,
                right: center + 16,
                bottom: plot_base + 26,
            };
            let active_label = if week {
                i == sel
            } else {
                day == data.dates[sel].day()
            };
            draw_text(
                hdc,
                &text,
                &lr,
                if active_label { fonts.f11b } else { fonts.f10 },
                if active_label { p.accent } else { p.muted },
                DT_CENTER | DT_TOP | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
    }
    draw_chart_footer(hdc, fonts, p, &data, today, card);
}

unsafe fn draw_traffic_card(hdc: HDC, fonts: &Fonts, p: &Palette, state: &AppState, top: i32) {
    let x = 32;
    let y = top;
    let w = 936;
    let h = 248;
    let card = RECT {
        left: x,
        top: y,
        right: x + w,
        bottom: y + h,
    };
    fill_round(hdc, &card, 20, p.hero_bg);
    stroke_round(hdc, &card, 20, p.hero_border, 1);
    let stale = data_stale(state);
    let q = state.quota.as_ref();
    // --- Ring (always on the deep-ink hero surface) -----------------------
    let cx = x + 88;
    let cy = y + 122;
    let radius = 48;
    let thickness = 10;
    draw_ring(hdc, cx, cy, radius, thickness, p.hero_track, -90.0, 360.0);
    let (sweep, ring_color, center_text): (f32, u32, String) = match q {
        None => (0.0, p.hero_muted, "--".into()),
        Some(q) => match q.plan {
            PlanKind::Unlimited => (
                360.0,
                if stale { p.hero_muted } else { p.hero_accent },
                "不限量".into(),
            ),
            PlanKind::Zero => (0.0, p.hero_muted, "0%".into()),
            PlanKind::Unknown => (0.0, p.hero_muted, "--".into()),
            PlanKind::Metered => match q.percent() {
                Some(pct) => {
                    let warn = state.settings.warn_percent as f64;
                    let col = if stale {
                        p.hero_muted
                    } else if pct >= 95.0 {
                        p.hero_danger
                    } else if warn > 0.0 && pct >= warn {
                        p.hero_warn
                    } else {
                        p.hero_accent
                    };
                    let text = if pct >= 100.0 {
                        "100%".to_string()
                    } else {
                        format!("{}%", pct.floor().max(0.0) as i32)
                    };
                    (pct.clamp(0.0, 100.0) as f32 * 3.6, col, text)
                }
                None => (0.0, p.hero_muted, "--".into()),
            },
        },
    };
    if sweep >= 0.05 {
        draw_ring(hdc, cx, cy, radius, thickness, ring_color, -90.0, sweep);
    }
    let center_font = if q.map(|q| q.plan == PlanKind::Unlimited).unwrap_or(false) {
        fonts.f22b
    } else {
        fonts.f28b
    };
    let center_rect = RECT {
        left: cx - 48,
        top: cy - 24,
        right: cx + 48,
        bottom: cy + 8,
    };
    draw_text(
        hdc,
        &center_text,
        &center_rect,
        center_font,
        if stale { p.hero_muted } else { p.hero_text },
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let cap_rect = RECT {
        left: cx - 48,
        top: cy + 12,
        right: cx + 48,
        bottom: cy + 30,
    };
    draw_text(
        hdc,
        "已用占比",
        &cap_rect,
        fonts.f9,
        p.hero_muted,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );

    // --- Remaining allowance and plan breakdown ---------------------------
    let left = x + 182;
    let label = "今日还剩";
    draw_text(
        hdc,
        label,
        &RECT {
            left,
            top: y + 27,
            right: left + 100,
            bottom: y + 46,
        },
        fonts.f11,
        p.hero_muted,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    if stale {
        let lw = measure_text(hdc, label, fonts.f11).0;
        let pill = RECT {
            left: left + lw + 12,
            top: y + 28,
            right: left + lw + 12 + 82,
            bottom: y + 46,
        };
        fill_round(hdc, &pill, 9, p.hero_stale_bg);
        draw_text(
            hdc,
            "可能已过期",
            &RECT {
                left: pill.left,
                top: y + 28,
                right: pill.right,
                bottom: y + 46,
            },
            fonts.f10b,
            p.hero_stale_fg,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
    let (num, unit) = match q {
        Some(q) => remaining_parts(q),
        None => ("--".to_string(), String::new()),
    };
    let big_color = if stale || q.is_none() || matches!(q.map(|q| q.plan), Some(PlanKind::Unknown))
    {
        p.hero_muted
    } else {
        p.hero_text
    };
    let num_rect = RECT {
        left,
        top: y + 42,
        right: left + 300,
        bottom: y + 104,
    };
    let num_font = if num.chars().count() > 5 {
        fonts.f44b
    } else {
        fonts.f48b
    };
    draw_text(
        hdc,
        &num,
        &num_rect,
        num_font,
        big_color,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    if !unit.is_empty() {
        let num_w = measure_text(hdc, &num, num_font).0;
        let ux = left + num_w + 8;
        let unit_rect = RECT {
            left: ux,
            top: y + 71,
            right: (ux + 62).min(x + 622),
            bottom: y + 101,
        };
        draw_text(
            hdc,
            &unit,
            &unit_rect,
            fonts.f20b,
            p.hero_secondary,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
    let used_total = match q {
        None => "已用 — · 合计额度 —".to_string(),
        Some(q) => match q.plan {
            PlanKind::Unknown => "已用 — · 合计额度 —".to_string(),
            PlanKind::Unlimited => format!(
                "已用 {} · 合计额度 不限量",
                q.used_bytes.map(fmt_bytes).unwrap_or_else(|| "—".into())
            ),
            PlanKind::Zero => format!(
                "已用 {} · 合计额度 {}",
                q.used_bytes.map(fmt_bytes).unwrap_or_else(|| "0 B".into()),
                q.total_bytes.map(fmt_bytes).unwrap_or_else(|| "0 B".into())
            ),
            PlanKind::Metered => format!(
                "已用 {} · 合计额度 {}",
                q.used_bytes.map(fmt_bytes).unwrap_or_else(|| "—".into()),
                q.total_bytes.map(fmt_bytes).unwrap_or_else(|| "—".into())
            ),
        },
    };
    draw_text(
        hdc,
        &used_total,
        &RECT {
            left,
            top: y + 108,
            right: x + 628,
            bottom: y + 130,
        },
        fonts.f12,
        p.hero_secondary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let base_text = match q {
        None
        | Some(QuotaInfo {
            plan: PlanKind::Unknown,
            ..
        }) => "暂无可靠数据".to_string(),
        Some(q) => match q.plan {
            PlanKind::Unlimited => "不限量".to_string(),
            PlanKind::Zero => "未订阅或额度为 0".to_string(),
            _ => q.base_bytes.map(fmt_bytes).unwrap_or_else(|| "未知".into()),
        },
    };
    let addon_text = match q {
        Some(q) => match q.addon_bytes {
            Some(a) if a > 0 => format!("+{}", fmt_bytes(a)),
            Some(_) => "0 B".to_string(),
            None => "—".to_string(),
        },
        None => "—".to_string(),
    };
    let plan_line = format!("套餐 {} · 今日加购 {}", base_text, addon_text);
    draw_text(
        hdc,
        &plan_line,
        &RECT {
            left,
            top: y + 134,
            right: x + 628,
            bottom: y + 157,
        },
        fonts.f11,
        p.hero_secondary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    // No raw portal text or diagnostic sentence in the calm view. Exact
    // add-on notes remain visible in Data & logs.
    fill_rect(
        hdc,
        &RECT {
            left: x + 660,
            top: y + 31,
            right: x + 661,
            bottom: y + 217,
        },
        p.hero_divider,
    );
    let samples = q.map(|x| x.samples_today).unwrap_or(0);
    let updated = q.map(|x| x.updated_ms).unwrap_or(0);
    let upd_text = if updated > 0 {
        fmt_datetime(updated)
    } else {
        "—".into()
    };
    let acct_status = q
        .map(|x| x.account_status.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("—");
    let expires = q
        .map(|x| x.expires.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("—");
    let campus = if state.status == AppStatus::NotCampus {
        "当前不在校园网"
    } else if state.campus_confirmed {
        "已确认"
    } else {
        "未确认"
    };
    let username = if state.username.trim().is_empty() {
        "未保存".to_string()
    } else {
        state.username.clone()
    };
    let rows = [
        ("当前账号".to_string(), username),
        ("今日采样".to_string(), format!("{} 次", samples)),
        ("最近更新".to_string(), upd_text),
        ("账号状态".to_string(), acct_status.to_string()),
        ("账号到期".to_string(), expires.to_string()),
        ("校园网环境".to_string(), campus.to_string()),
    ];
    for (i, (label, value)) in rows.iter().enumerate() {
        let row_top = y + 30 + i as i32 * 30;
        draw_text(
            hdc,
            label,
            &RECT {
                left: x + 684,
                top: row_top,
                right: x + 760,
                bottom: row_top + 24,
            },
            fonts.f11,
            p.hero_muted,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        let value_color = if i == 0 {
            p.hero_text
        } else if i == 2 && stale {
            p.hero_warn
        } else if i == 5 && state.status == AppStatus::NotCampus {
            p.hero_warn
        } else {
            p.hero_secondary
        };
        draw_text(
            hdc,
            value,
            &RECT {
                left: x + 752,
                top: row_top,
                right: x + w - 24,
                bottom: row_top + 24,
            },
            if i == 0 { fonts.f12 } else { fonts.f11 },
            value_color,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
}

pub fn scaled_rect(r: RECT) -> RECT {
    RECT {
        left: px(r.left),
        top: px(r.top),
        right: px(r.right),
        bottom: px(r.bottom),
    }
}

pub unsafe fn layout_main_controls() {
    let ui = ui_ref();
    if ui.main.is_null() || UI.is_null() {
        return;
    }
    let has_banner = {
        let sh = lock_shared(&ui.shared);
        banner_for(&sh.state).is_some()
    };
    let top = if has_banner { 788 } else { 716 };
    let defs: [(usize, i32, i32, i32, i32); 6] = [
        (IDC_MAIN_CHECK, 32, top, 112, 44),
        (IDC_MAIN_TOGGLE, 156, top, 148, 44),
        (IDC_MAIN_ACCOUNT, 468, top, 124, 44),
        (IDC_MAIN_DATA, 600, top, 124, 44),
        (IDC_MAIN_SETTINGS, 732, top, 84, 44),
        (IDC_MAIN_PORTAL, 824, top, 144, 44),
    ];
    for (id, x, y, w, h) in defs {
        let hwnd = dialogs::child(ui.main, id);
        if !hwnd.is_null() {
            MoveWindow(hwnd, px(x), px(y), px(w), px(h), 1);
        }
    }
    let banner_btn = dialogs::child(ui.main, IDC_BANNER);
    if !banner_btn.is_null() {
        MoveWindow(banner_btn, px(836), px(98), px(108), px(36), 1);
    }
}

// 96x96 top-down premultiplied BGRA generated from the supplied logo.png by
// tools/build_brand_assets.py. Keeping it in the executable lets the header
// paint the real S-Link mark at every DPI without external files or GDI+.
const BRAND_MARK: &[u8] = include_bytes!("../assets/stulink-mark-96.bgra");

unsafe fn paint_brand_mark(hdc: HDC, x: i32, y: i32, _p: &Palette) {
    const SOURCE: i32 = 96;
    let mut bmi: BITMAPINFO = std::mem::zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = SOURCE;
    bmi.bmiHeader.biHeight = -SOURCE;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = 0; // BI_RGB
    bmi.bmiHeader.biSizeImage = (SOURCE * SOURCE * 4) as u32;
    let mut bits: *mut std::ffi::c_void = null_mut();
    let screen = GetDC(null_mut());
    let bitmap = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    ReleaseDC(null_mut(), screen);
    if bitmap.is_null() || bits.is_null() || BRAND_MARK.len() != (SOURCE * SOURCE * 4) as usize {
        return;
    }
    std::ptr::copy_nonoverlapping(BRAND_MARK.as_ptr(), bits as *mut u8, BRAND_MARK.len());
    let mem = CreateCompatibleDC(hdc);
    let old = SelectObject(mem, bitmap as HGDIOBJ);
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = AlphaBlend(hdc, x, y, 36, 36, mem, 0, 0, SOURCE, SOURCE, blend);
    SelectObject(mem, old);
    DeleteDC(mem);
    DeleteObject(bitmap as HGDIOBJ);
}

unsafe fn paint_main_content(hdc: HDC, width: i32, height: i32) {
    let ui = ui_ref();
    let p = palette(ui.dark);
    let fonts = Fonts::new();
    let state = {
        let sh = lock_shared(&ui.shared);
        sh.state.clone()
    };
    let now = now_ms();
    let today = Local::now().date_naive();
    fill_rect(
        hdc,
        &RECT {
            left: 0,
            top: 0,
            right: width,
            bottom: height,
        },
        p.bg,
    );
    // --- Header: brand lockup on the left, only status + countdown on the right.
    paint_brand_mark(hdc, 32, 20, &p);
    draw_text(
        hdc,
        "STULink",
        &RECT {
            left: 80,
            top: 15,
            right: 220,
            bottom: 49,
        },
        fonts.brand,
        p.text,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let brand_w = measure_text(hdc, "STULink", fonts.brand).0;
    draw_text(
        hdc,
        "汕头大学 · 校园网自动认证与流量",
        &RECT {
            left: 80 + brand_w + 14,
            top: 23,
            right: 500,
            bottom: 49,
        },
        fonts.f11,
        p.secondary,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    let (sfg, sbg) = status_colors(&p, &state);
    let slabel = status_label(state.status);
    let sw = measure_text(hdc, slabel, fonts.f13b).0 + 41;
    let sx = 968 - sw;
    let capsule = RECT {
        left: sx,
        top: 20,
        right: 968,
        bottom: 52,
    };
    fill_round(hdc, &capsule, 16, sbg);
    let brush = CreateSolidBrush(sfg);
    let oldb = SelectObject(hdc, brush);
    let oldp = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    Ellipse(hdc, sx + 14, 33, sx + 21, 40);
    SelectObject(hdc, oldp);
    SelectObject(hdc, oldb);
    DeleteObject(brush as HGDIOBJ);
    draw_text(
        hdc,
        slabel,
        &RECT {
            left: sx + 28,
            top: 20,
            right: 968 - 11,
            bottom: 52,
        },
        fonts.f13b,
        sfg,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_text(
        hdc,
        &countdown_text(&state, now),
        &RECT {
            left: 520,
            top: 20,
            right: sx - 16,
            bottom: 52,
        },
        fonts.f11,
        p.muted,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    // --- Actionable banner only. Connected / starting states stay quiet.
    let bn = banner_for(&state);
    if let Some(bn) = &bn {
        let tone = bn.tone;
        let banner_rect = RECT {
            left: 32,
            top: 84,
            right: 968,
            bottom: 148,
        };
        fill_round(hdc, &banner_rect, 12, banner_bg(&p, tone));
        let brush = CreateSolidBrush(banner_fg(&p, tone));
        let oldb = SelectObject(hdc, brush);
        let oldp = SelectObject(hdc, GetStockObject(NULL_PEN));
        Ellipse(hdc, 50, 112, 59, 121);
        SelectObject(hdc, oldp);
        SelectObject(hdc, oldb);
        DeleteObject(brush as HGDIOBJ);
        draw_text(
            hdc,
            &bn.title,
            &RECT {
                left: 70,
                top: 93,
                right: 826,
                bottom: 117,
            },
            fonts.f13b,
            banner_fg(&p, tone),
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_text(
            hdc,
            &bn.body,
            &RECT {
                left: 70,
                top: 117,
                right: 826,
                bottom: 139,
            },
            fonts.f11,
            p.secondary,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    }
    let shift = if bn.is_some() { BANNER_SHIFT } else { 0 };
    // --- Traffic hero and history charts.
    draw_traffic_card(hdc, &fonts, &p, &state, 92 + shift);
    let week_focus = ui.chart_focus == ChartFocus::Week;
    let week_card = (WEEK_CARD.0, WEEK_CARD.1 + shift, WEEK_CARD.2, WEEK_CARD.3);
    let month_card = (
        MONTH_CARD.0,
        MONTH_CARD.1 + shift,
        MONTH_CARD.2,
        MONTH_CARD.3,
    );
    draw_chart(
        hdc,
        &fonts,
        &p,
        &state,
        today,
        week_card,
        true,
        ui.week_sel,
        week_focus,
    );
    draw_chart(
        hdc,
        &fonts,
        &p,
        &state,
        today,
        month_card,
        false,
        ui.month_sel,
        !week_focus,
    );
    if bn.is_none() {
        draw_text(
            hdc,
            "非官方个人工具 · 与汕头大学无隶属关系",
            &RECT {
                left: 32,
                top: 792,
                right: 968,
                bottom: 814,
            },
            fonts.f10,
            p.muted,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
    }
}

unsafe fn paint_main(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let hdc = BeginPaint(hwnd, &mut ps);
    if hdc.is_null() {
        return;
    }
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    GetClientRect(hwnd, &mut rc);
    let w = rc.right.max(1);
    let h = rc.bottom.max(1);
    let mem = CreateCompatibleDC(hdc);
    if mem.is_null() {
        map_dc_to_dip(hdc, MAIN_W, MAIN_H, w, h);
        paint_main_content(hdc, MAIN_W, MAIN_H);
    } else {
        let bmp = CreateCompatibleBitmap(hdc, w, h);
        if bmp.is_null() {
            map_dc_to_dip(hdc, MAIN_W, MAIN_H, w, h);
            paint_main_content(hdc, MAIN_W, MAIN_H);
            DeleteDC(mem);
        } else {
            let old = SelectObject(mem, bmp);
            map_dc_to_dip(mem, MAIN_W, MAIN_H, w, h);
            paint_main_content(mem, MAIN_W, MAIN_H);
            let _ = StretchBlt(hdc, 0, 0, w, h, mem, 0, 0, MAIN_W, MAIN_H, SRCCOPY);
            SelectObject(mem, old);
            DeleteObject(bmp as HGDIOBJ);
            DeleteDC(mem);
        }
    }
    EndPaint(hwnd, &ps);
}

fn chart_hit(card: (i32, i32, i32, i32), count: usize, x: i32, y: i32) -> Option<usize> {
    let (cx, cy, cw, ch) = card;
    let plot_left = cx + PLOT_LEFT;
    let plot_right = cx + cw - PLOT_RIGHT;
    let top = cy + PLOT_TOP - 8;
    let bottom = cy + PLOT_BASE + 26;
    if count == 0 || x < plot_left || x >= plot_right || y < top || y > bottom || y > cy + ch {
        return None;
    }
    let plot_w = (plot_right - plot_left) as f32;
    let slot = plot_w / count as f32;
    let idx = ((x - plot_left) as f32 / slot).floor() as i32;
    Some(idx.clamp(0, count as i32 - 1) as usize)
}

unsafe fn handle_chart_click(ui: &mut Ui, x: i32, y: i32) {
    let x = (x as f64 * 96.0 / ui.dpi.max(96) as f64).round() as i32;
    let mut y = (y as f64 * 96.0 / ui.dpi.max(96) as f64).round() as i32;
    let has_banner = {
        let sh = lock_shared(&ui.shared);
        banner_for(&sh.state).is_some()
    };
    if has_banner {
        y -= BANNER_SHIFT;
    }
    let today = Local::now().date_naive();
    if let Some(idx) = chart_hit(WEEK_CARD, 7, x, y) {
        ui.week_sel = idx;
        ui.chart_focus = ChartFocus::Week;
        SetFocus(ui.main);
        InvalidateRect(ui.main, null(), 1);
        return;
    }
    let month_len = month_dates(today.year(), today.month()).len();
    if let Some(idx) = chart_hit(MONTH_CARD, month_len, x, y) {
        ui.month_sel = idx;
        ui.chart_focus = ChartFocus::Month;
        SetFocus(ui.main);
        InvalidateRect(ui.main, null(), 1);
    }
}

unsafe fn handle_chart_key(ui: &mut Ui, vk: usize) {
    if vk != VK_LEFT as usize && vk != VK_RIGHT as usize {
        return;
    }
    let today = Local::now().date_naive();
    let len = match ui.chart_focus {
        ChartFocus::Week => 7,
        ChartFocus::Month => month_dates(today.year(), today.month()).len(),
    };
    let slot = match ui.chart_focus {
        ChartFocus::Week => &mut ui.week_sel,
        ChartFocus::Month => &mut ui.month_sel,
    };
    let cur = (*slot).min(len.saturating_sub(1));
    *slot = if vk == VK_LEFT as usize {
        cur.saturating_sub(1)
    } else {
        (cur + 1).min(len.saturating_sub(1))
    };
    InvalidateRect(ui.main, null(), 1);
}

unsafe fn create_main_controls(hwnd: HWND, inst: *mut std::ffi::c_void) {
    let defs: [(usize, &str, i32, i32); 6] = [
        (IDC_MAIN_CHECK, "立即检查", 32, 112),
        (IDC_MAIN_TOGGLE, "暂停自动登录", 156, 148),
        (IDC_MAIN_ACCOUNT, "账号与密码", 468, 124),
        (IDC_MAIN_DATA, "数据与日志", 600, 124),
        (IDC_MAIN_SETTINGS, "设置", 732, 84),
        (IDC_MAIN_PORTAL, "上网认证官网", 824, 144),
    ];
    for (id, label, x, w) in defs {
        create_owner_button(hwnd, id, label, x, 716, w, 44, inst);
    }
    let banner_btn = create_owner_button(hwnd, IDC_BANNER, "立即检查", 836, 98, 108, 36, inst);
    let show_banner_btn = {
        let sh = lock_shared(&(*UI).shared);
        banner_for(&sh.state).is_some()
    };
    if !banner_btn.is_null() && !show_banner_btn {
        ShowWindow(banner_btn, SW_HIDE_I);
    }
    layout_main_controls();
}

pub unsafe extern "system" fn main_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CREATE => {
            if !UI.is_null() {
                (*UI).main = hwnd;
                MAIN_HWND.store(hwnd as isize, Ordering::Release);
                let cs = &*(lparam as *const CREATESTRUCTW);
                create_main_controls(hwnd, cs.hInstance);
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            let ctl = GetDlgItem(hwnd, id as i32);
            if code == 0 && !UI.is_null() && !ctl.is_null() && ctl == lparam as HWND {
                dispatch_command(ui_ref(), id);
            }
            0
        }
        WM_STATE_CHANGED | WM_REFRESH_VIEW => {
            if !UI.is_null() {
                ui_ref().refresh_views();
            }
            0
        }
        WM_TIMER => {
            if !UI.is_null() {
                ui_ref().on_tick();
            }
            0
        }
        WM_PAINT => {
            paint_main(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_LBUTTONDOWN => {
            if !UI.is_null() {
                let x = (lparam & 0xFFFF) as i16 as i32;
                let y = ((lparam >> 16) & 0xFFFF) as i16 as i32;
                handle_chart_click(ui_ref(), x, y);
            }
            0
        }
        WM_KEYDOWN => {
            if !UI.is_null() {
                handle_chart_key(ui_ref(), wparam);
            }
            0
        }
        WM_CLOSE => {
            if !UI.is_null() {
                ui_ref().hide_main();
            }
            0
        }
        WM_DESTROY => {
            MAIN_HWND.store(0, Ordering::Release);
            PostQuitMessage(0);
            0
        }
        WM_NOTIFY_BALLOON => {
            if lparam != 0 && !UI.is_null() {
                let payload = Box::from_raw(lparam as *mut (String, String));
                let _ = ui_ref().show_balloon(&payload.0, &payload.1);
            }
            0
        }
        WM_SHOWAPP => {
            if !UI.is_null() {
                ui_ref().show_main();
            }
            0
        }
        WM_TRAY => {
            if !UI.is_null() {
                let ev = (lparam & 0xFFFF) as u32;
                match ev {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => ui_ref().show_main(),
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_tray_menu(ui_ref()),
                    _ => {}
                }
            }
            0
        }
        WM_DRAWITEM => {
            let dis = lparam as *const DRAWITEMSTRUCT;
            if !dis.is_null() {
                let id = wparam as usize;
                let item = GetDlgItem(hwnd, id as i32);
                if !item.is_null()
                    && (*dis).CtlID as usize == id
                    && (*dis).hwndItem == item
                {
                    return draw_owner_button(dis);
                }
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod countdown_tests {
    use super::*;
    use crate::model::{HistoryData, Settings};

    fn state_with(status: AppStatus, next_check_ms: Option<i64>) -> AppState {
        let mut s = AppState::new(
            Settings::default(),
            HistoryData::default(),
            true,
            "teststudent".into(),
            false,
        );
        s.status = status;
        s.next_check_ms = next_check_ms;
        s
    }

    #[test]
    fn offline_and_query_failed_states_hide_ticking_countdown() {
        let now = 1_000_000;
        for status in [
            AppStatus::NotCampus,
            AppStatus::QueryFailed,
            AppStatus::Offline,
            AppStatus::NightOffline,
        ] {
            let s = state_with(status, Some(now + 30 * 60 * 1000));
            let label = countdown_text(&s, now);
            assert!(
                !label.chars().any(|c| c.is_ascii_digit()),
                "offline-like state {status:?} must not show a countdown: {label}"
            );
        }
        assert!(countdown_text(&state_with(AppStatus::NotCampus, None), now).contains("非校园网"));
        assert!(countdown_text(&state_with(AppStatus::QueryFailed, None), now).contains("查询失败"));
    }

    #[test]
    fn connected_and_retrying_states_keep_normal_countdown() {
        let now = 1_000_000;
        let connected = state_with(AppStatus::Connected, Some(now + 95_000));
        assert!(countdown_text(&connected, now).contains("01:35"));
        let retrying = state_with(AppStatus::Retrying, Some(now + 240_000));
        assert!(countdown_text(&retrying, now).contains("04:00"));
    }

    #[test]
    fn manual_non_campus_banner_explains_the_switch() {
        let mut s = state_with(AppStatus::NotCampus, None);
        s.settings.force_not_campus = true;
        let banner = banner_for(&s).expect("manual non-campus state needs guidance");
        assert_eq!(banner.title, "已手动设为非校园网");
        assert_eq!(banner.action, "查看设置");
        assert_eq!(banner.action_id, IDC_MAIN_SETTINGS);
        assert!(banner.body.contains("关闭该选项并保存"));

        s.settings.force_not_campus = false;
        let banner = banner_for(&s).expect("automatic non-campus state needs guidance");
        assert_eq!(banner.title, "当前不在校园网");
        assert_eq!(banner.action, "立即检查");
    }
}
