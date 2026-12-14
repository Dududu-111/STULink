//! Modal-style utility windows (settings, account, data & logs), all native
//! Win32 dialogs owned by the main window and rendered with the same theme.

pub mod account;
pub mod data;
pub mod settings;

use super::*;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetDlgItem, GetWindowLongPtrW, SetWindowLongPtrW,
};

pub const DIALOG_SETTINGS: usize = 1;
pub const DIALOG_ACCOUNT: usize = 2;
pub const DIALOG_DATA: usize = 3;

pub const IDC_SET_PAUSED: usize = 2001;
pub const IDC_SET_FAIL: usize = 2002;
pub const IDC_SET_PAUSE_MIN: usize = 2003;
pub const IDC_SET_DAY_INT: usize = 2004;
pub const IDC_SET_NIGHT_INT: usize = 2005;
pub const IDC_SET_NIGHT_START: usize = 2006;
pub const IDC_SET_NIGHT_END: usize = 2007;
pub const IDC_SET_NIGHT_ALLOW: usize = 2008;
pub const IDC_SET_NIGHT_RECORD: usize = 2009;
pub const IDC_SET_MORNING: usize = 2010;
pub const IDC_SET_WARN: usize = 2011;
pub const IDC_SET_NOTIFY: usize = 2012;
pub const IDC_SET_URGENT: usize = 2013;
pub const IDC_SET_URGENT_MB: usize = 2018;
pub const IDC_SET_FORCE_NONCAMPUS: usize = 2019;
pub const IDC_SET_STARTUP: usize = 2014;
pub const IDC_SET_SAVE: usize = 2015;
pub const IDC_SET_DEFAULTS: usize = 2016;
pub const IDC_SET_CANCEL: usize = 2017;

pub const IDC_ACC_USER: usize = 2201;
pub const IDC_ACC_PASS: usize = 2202;
pub const IDC_ACC_SHOW: usize = 2203;
pub const IDC_ACC_SAVE: usize = 2204;
pub const IDC_ACC_CLEAR: usize = 2205;
pub const IDC_ACC_CANCEL: usize = 2206;

pub const IDC_DATA_REFRESH: usize = 2401;
pub const IDC_DATA_COPY_DIR: usize = 2402;
pub const IDC_DATA_COPY_LOG: usize = 2403;
pub const IDC_DATA_CLOSE: usize = 2404;
pub const IDC_LOG_VIEW: usize = 2405;

// Compatibility names used by the main-window button styling helpers.
pub const IDC_SAVE_CREDS: usize = IDC_ACC_SAVE;
pub const IDC_CLEAR_CREDS: usize = IDC_ACC_CLEAR;
pub const IDC_SAVE_SETTINGS: usize = IDC_SET_SAVE;

pub unsafe fn child(parent: HWND, id: usize) -> HWND {
    GetDlgItem(parent, id as i32)
}

fn title_for(kind: usize) -> (&'static str, i32, i32) {
    match kind {
        DIALOG_SETTINGS => ("STULink 设置", settings::CLIENT_W, settings::CLIENT_H),
        DIALOG_ACCOUNT => ("STULink 账号与密码", account::CLIENT_W, account::CLIENT_H),
        _ => ("STULink 数据与日志", data::CLIENT_W, data::CLIENT_H),
    }
}

pub fn is_checkbox_id(id: usize) -> bool {
    matches!(
        id,
        IDC_SET_PAUSED
            | IDC_SET_NIGHT_ALLOW
            | IDC_SET_NIGHT_RECORD
            | IDC_SET_MORNING
            | IDC_SET_NOTIFY
            | IDC_SET_STARTUP
            | IDC_SET_FORCE_NONCAMPUS
            | IDC_ACC_SHOW
    )
}

pub fn dialog_dims(kind: usize) -> (i32, i32) {
    let (_, w, h) = title_for(kind);
    (w, h)
}

pub unsafe extern "system" fn dialog_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // GWLP_USERDATA is -21 on 64-bit Windows.
    match msg {
        WM_CREATE => {
            let cs = &*(lparam as *const CREATESTRUCTW);
            let k = cs.lpCreateParams as usize;
            SetWindowLongPtrW(hwnd, -21, k as isize);
            let ui = ui_ref();
            match k {
                DIALOG_SETTINGS => {
                    ui.settings = hwnd;
                    settings::on_create(ui, hwnd);
                    0
                }
                DIALOG_ACCOUNT => {
                    ui.account = hwnd;
                    account::on_create(ui, hwnd);
                    0
                }
                DIALOG_DATA => {
                    ui.data = hwnd;
                    data::on_create(ui, hwnd);
                    0
                }
                _ => 0,
            }
        }
        WM_PAINT => {
            let k = GetWindowLongPtrW(hwnd, -21) as usize;
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            let ui = ui_ref();
            let (lw, lh) = dialog_dims(k);
            let mut cr: RECT = std::mem::zeroed();
            GetClientRect(hwnd, &mut cr);
            let ww = cr.right.max(1);
            let wh = cr.bottom.max(1);
            let mem = CreateCompatibleDC(hdc);
            let bmp = CreateCompatibleBitmap(hdc, ww, wh);
            let old = SelectObject(mem, bmp as HGDIOBJ);
            map_dc_to_dip(mem, lw, lh, ww, wh);
            match k {
                DIALOG_SETTINGS => settings::on_paint(ui, hwnd, mem),
                DIALOG_ACCOUNT => account::on_paint(ui, hwnd, mem),
                DIALOG_DATA => data::on_paint(ui, hwnd, mem),
                _ => {}
            }
            StretchBlt(hdc, 0, 0, ww, wh, mem, 0, 0, lw, lh, SRCCOPY);
            SelectObject(mem, old);
            DeleteObject(bmp as HGDIOBJ);
            DeleteDC(mem);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_CTLCOLORSTATIC | WM_CTLCOLOREDIT => {
            let k = GetWindowLongPtrW(hwnd, -21) as usize;
            let hdc = wparam as HDC;
            let ctl = lparam as HWND;
            let ui = ui_ref();
            let p = palette(ui.dark);
            if k == DIALOG_DATA && ctl == child(hwnd, IDC_LOG_VIEW) {
                SetTextColor(hdc, colorref(0xD7E2F2));
                SetBkColor(hdc, p.log_bg);
                SetBkMode(hdc, TRANSPARENT as i32);
                return ui.log_brush as LRESULT;
            }
            // Edit fields sit on card-coloured input boxes.
            let is_edit = msg == WM_CTLCOLOREDIT;
            let fg = p.text;
            let bg = if is_edit { p.input_bg } else { p.bg };
            SetTextColor(hdc, fg);
            SetBkColor(hdc, bg);
            SetBkMode(hdc, TRANSPARENT as i32);
            (if is_edit { ui.ctl_brush } else { ui.bg_brush }) as LRESULT
        }
        WM_DRAWITEM => {
            let dis = lparam as *const DRAWITEMSTRUCT;
            if !dis.is_null() {
                let id = wparam as usize;
                let ctl = GetDlgItem(hwnd, id as i32);
                if !ctl.is_null()
                    && (*dis).CtlID as usize == id
                    && (*dis).hwndItem == ctl
                {
                    return draw_owner_button(dis);
                }
            }
            0
        }
        WM_COMMAND => {
            let id = (wparam & 0xFFFF) as usize;
            let code = ((wparam >> 16) & 0xFFFF) as u32;
            let ctl = GetDlgItem(hwnd, id as i32);
            if ctl.is_null() || ctl != lparam as HWND {
                return 0;
            }
            let k = GetWindowLongPtrW(hwnd, -21) as usize;
            let ui = ui_ref();
            if is_checkbox_id(id) && code == 0 {
                set_checked(ctl, !is_checked(ctl));
                InvalidateRect(ctl, null(), 1);
            }
            match k {
                DIALOG_SETTINGS => settings::on_command(ui, hwnd, id, code, lparam as HWND),
                DIALOG_ACCOUNT => account::on_command(ui, hwnd, id, code, lparam as HWND),
                DIALOG_DATA => data::on_command(ui, hwnd, id, code),
                _ => 0,
            }
        }
        WM_KEYDOWN => {
            if wparam == 0x1B {
                // Esc = cancel/close
                let _ = SendMessageW(hwnd, WM_CLOSE, 0, 0);
                return 0;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CLOSE => {
            let k = GetWindowLongPtrW(hwnd, -21) as usize;
            if k == DIALOG_SETTINGS || k == DIALOG_ACCOUNT || k == DIALOG_DATA {
                DestroyWindow(hwnd);
            } else {
                return DefWindowProcW(hwnd, msg, wparam, lparam);
            }
            0
        }
        WM_DESTROY => {
            let k = GetWindowLongPtrW(hwnd, -21) as usize;
            let ui = ui_ref();
            match k {
                DIALOG_SETTINGS => ui.settings = null_mut(),
                DIALOG_ACCOUNT => ui.account = null_mut(),
                DIALOG_DATA => ui.data = null_mut(),
                _ => {}
            }
            // Only go fully idle when the main window is hidden as well. A
            // visible main panel still needs its countdown and theme polling
            // after a dialog closes.
            let main_hidden = ui.main.is_null() || IsWindowVisible(ui.main) == 0;
            if main_hidden && ui.settings.is_null() && ui.account.is_null() && ui.data.is_null() {
                ui.stop_timer();
            }
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub unsafe fn create_dialog(ui: &mut Ui, kind: usize) -> HWND {
    let (title, w, h) = title_for(kind);
    let cls = wide("STULinkDialog");
    let t = wide(title);
    let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    let mut wr = RECT {
        left: 0,
        top: 0,
        right: dip_px_at(w, ui.dpi),
        bottom: dip_px_at(h, ui.dpi),
    };
    AdjustWindowRectEx(&mut wr, style, 0, 0);
    let ww = wr.right - wr.left;
    let wh = wr.bottom - wr.top;
    let mut mr: RECT = std::mem::zeroed();
    if !ui.main.is_null() {
        GetWindowRect(ui.main, &mut mr);
    }
    let mut mx = if mr.right > mr.left { mr.left } else { 0 } + 16;
    let mut my = if mr.bottom > mr.top { mr.top } else { 0 } + 12;
    // Keep the whole dialog inside the work area on high-DPI / small screens.
    let mut work: RECT = std::mem::zeroed();
    if SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        &mut work as *mut RECT as *mut std::ffi::c_void,
        0,
    ) != 0
        && work.right > work.left
        && work.bottom > work.top
    {
        mx = mx.min(work.right - ww - 8).max(work.left + 8);
        my = my.min(work.bottom - wh - 8).max(work.top + 8);
    }
    let hwnd = CreateWindowExW(
        0,
        cls.as_ptr(),
        t.as_ptr(),
        style,
        mx,
        my,
        ww,
        wh,
        ui.main,
        null_mut(),
        ui.hinst,
        kind as *const std::ffi::c_void,
    );
    if !hwnd.is_null() {
        apply_app_icons(hwnd);
        apply_title_theme(hwnd, ui.dark);
        ShowWindow(hwnd, SW_SHOW_I);
        SetForegroundWindow(hwnd);
        ui.ensure_timer();
    }
    hwnd
}

unsafe fn bring_to_front(ui: &mut Ui, hwnd: HWND) {
    if !hwnd.is_null() && IsWindow(hwnd) != 0 {
        ShowWindow(hwnd, SW_SHOW_I);
        SetForegroundWindow(hwnd);
        ui.ensure_timer();
    }
}

pub unsafe fn open_settings(ui: &mut Ui) {
    if !ui.settings.is_null() && IsWindow(ui.settings) != 0 {
        bring_to_front(ui, ui.settings);
        return;
    }
    let h = create_dialog(ui, DIALOG_SETTINGS);
    if h.is_null() {
        message_box(ui.main, "无法打开设置窗口，请稍后重试。", "STULink", 0x30);
    }
}

pub unsafe fn open_account(ui: &mut Ui) {
    if !ui.account.is_null() && IsWindow(ui.account) != 0 {
        bring_to_front(ui, ui.account);
        return;
    }
    let h = create_dialog(ui, DIALOG_ACCOUNT);
    if h.is_null() {
        message_box(ui.main, "无法打开账号窗口，请稍后重试。", "STULink", 0x30);
    }
}

pub unsafe fn open_data(ui: &mut Ui) {
    if !ui.data.is_null() && IsWindow(ui.data) != 0 {
        bring_to_front(ui, ui.data);
        data::refresh(ui);
        return;
    }
    ui.data_initialized = false;
    let h = create_dialog(ui, DIALOG_DATA);
    if h.is_null() {
        message_box(
            ui.main,
            "无法打开数据与日志窗口，请稍后重试。",
            "STULink",
            0x30,
        );
    }
}

pub unsafe fn close_all(ui: &mut Ui) {
    for h in [ui.data, ui.account, ui.settings] {
        if !h.is_null() && IsWindow(h) != 0 {
            DestroyWindow(h);
        }
    }
    ui.data = null_mut();
    ui.account = null_mut();
    ui.settings = null_mut();
}

pub unsafe fn refresh_data_window(ui: &mut Ui) {
    if ui.data.is_null() || IsWindow(ui.data) == 0 {
        return;
    }
    data::refresh(ui);
}
