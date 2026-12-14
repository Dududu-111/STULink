//! Account & password dialog: DPAPI-protected credential storage, immediate
//! retry after a password update, and an explicit clear-account action.

use super::super::*;
use super::*;
use crate::engine::{lock_shared, request_reset_and_check, wake_worker};
use crate::platform::{save_credentials, Credentials};
use crate::storage::{delete_credentials, log_line};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    DestroyWindow, GetWindowLongPtrW, SetWindowLongPtrW, GWL_STYLE,
};

pub const CLIENT_W: i32 = 560;
pub const CLIENT_H: i32 = 548;
const ES_PASSWORD: u32 = 0x0020;
const ES_MULTILINE: u32 = 0x0004;

pub unsafe fn on_create(ui: &mut Ui, hwnd: HWND) {
    let username = {
        let sh = lock_shared(&ui.shared);
        sh.state.username.clone()
    };
    let u = create_edit(
        hwnd,
        IDC_ACC_USER,
        &username,
        114,
        94,
        410,
        36,
        0,
        ui.ctl_font,
        ui.hinst,
    );
    let passw = create_edit(
        hwnd,
        IDC_ACC_PASS,
        "",
        114,
        146,
        410,
        36,
        ES_PASSWORD,
        ui.ctl_font,
        ui.hinst,
    );
    SendMessageW(u, 0x00C5, 32, 0); // EM_SETLIMITTEXT
    SendMessageW(passw, 0x00C5, 128, 0);
    create_checkbox(
        hwnd,
        IDC_ACC_SHOW,
        "显示密码",
        114,
        190,
        180,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    create_owner_button(
        hwnd,
        IDC_ACC_CLEAR,
        "清除已保存的账号",
        12,
        482,
        170,
        42,
        ui.hinst,
    );
    create_owner_button(hwnd, IDC_ACC_CANCEL, "取消", 322, 482, 90, 42, ui.hinst);
    create_owner_button(
        hwnd,
        IDC_ACC_SAVE,
        "保存并登录",
        420,
        482,
        116,
        42,
        ui.hinst,
    );
    if username.trim().is_empty() {
        SetFocus(u);
    } else {
        SetFocus(passw);
    }
}

unsafe fn line(hdc: HDC, font: HFONT, text: &str, x: i32, y: i32, w: i32, color: u32) {
    draw_text(
        hdc,
        text,
        &RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + 22,
        },
        font,
        color,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

pub unsafe fn on_paint(ui: &mut Ui, hwnd: HWND, hdc: HDC) {
    let p = palette(ui.dark);
    let _ = hwnd;
    fill_rect(
        hdc,
        &RECT {
            left: 0,
            top: 0,
            right: CLIENT_W,
            bottom: CLIENT_H,
        },
        p.bg,
    );
    let fonts = Fonts::new();
    draw_text(
        hdc,
        "账号与密码",
        &RECT {
            left: 24,
            top: 12,
            right: 420,
            bottom: 48,
        },
        fonts.f24b,
        p.text,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    line(
        hdc,
        fonts.f11,
        "凭据只保存在本机，使用当前 Windows 用户加密。",
        24,
        50,
        512,
        p.muted,
    );
    line(hdc, fonts.f13, "学号", 32, 98, 74, p.text);
    line(hdc, fonts.f13, "密码", 32, 150, 74, p.text);
    let card = RECT {
        left: 24,
        top: 226,
        right: CLIENT_W - 24,
        bottom: CLIENT_H - 100,
    };
    fill_round(hdc, &card, 12, p.card);
    stroke_round(hdc, &card, 12, p.border, px(1).max(1));
    let (has, name, rejected, cred_err, has_note) = {
        let sh = lock_shared(&ui.shared);
        (
            sh.state.has_account,
            sh.state.username.clone(),
            sh.state.password_rejected,
            sh.credentials_error.clone(),
            sh.state.has_account,
        )
    };
    let mut y = 240;
    if let Some(err) = cred_err {
        line(
            hdc,
            fonts.f11b,
            &format!(
                "已保存的凭据无法读取：{}",
                err.chars().take(38).collect::<String>()
            ),
            40,
            y,
            416,
            p.danger,
        );
        y += 27;
    } else if has && has_note {
        line(
            hdc,
            fonts.f11b,
            &format!("当前已保存学号：{}", name),
            44,
            y,
            472,
            p.accent,
        );
        y += 27;
    }
    if rejected {
        line(
            hdc,
            fonts.f11b,
            "门户曾拒绝当前密码：保存新密码后会立即重试。",
            44,
            y,
            472,
            p.danger,
        );
        y += 27;
    }
    line(
        hdc,
        fonts.f11,
        "• 保存后会立即用此账号登录；门户提示操作频繁时暂停等待。",
        44,
        y,
        472,
        p.secondary,
    );
    y += 26;
    line(
        hdc,
        fonts.f11,
        "• 门户明确提示密码错误时会停止重试，保存新密码后解除。",
        44,
        y,
        472,
        p.secondary,
    );
    y += 28;
    line(
        hdc,
        fonts.f10,
        "密码框不会回填旧密码；取消不会改动已保存的账号。",
        44,
        y + 8,
        472,
        p.muted,
    );
}

unsafe fn on_save(ui: &mut Ui, hwnd: HWND) {
    let raw_user = get_text(child(hwnd, IDC_ACC_USER));
    let raw_pass = get_text(child(hwnd, IDC_ACC_PASS));
    let user = raw_user.trim().to_string();
    if user.is_empty() {
        message_box(
            hwnd,
            "请输入学号。\n\n学号和密码都会在本机加密保存，保存后立即尝试验证并登录。",
            "STULink · 还没有填写学号",
            0x30,
        );
        SetFocus(child(hwnd, IDC_ACC_USER));
        return;
    }
    if user.chars().count() > 32 || user.chars().any(|c| c.is_whitespace() || c.is_control()) {
        message_box(hwnd, "学号格式不正确：不能包含空格或控制字符，最长 32 个字符。\n\n请检查后再保存；本次没有更改已保存的账号。", "STULink · 学号格式不正确", 0x30);
        SetFocus(child(hwnd, IDC_ACC_USER));
        return;
    }
    if raw_pass.is_empty() {
        message_box(
            hwnd,
            "请输入校园网密码。\n\n门户拒绝密码时工具不会反复重试；保存新密码后会立即重试。",
            "STULink · 还没有填写密码",
            0x30,
        );
        SetFocus(child(hwnd, IDC_ACC_PASS));
        return;
    }
    if raw_pass.chars().count() > 128 {
        message_box(
            hwnd,
            "密码过长（最多 128 个字符）。请检查是否误粘贴了其他内容。",
            "STULink · 密码过长",
            0x30,
        );
        SetFocus(child(hwnd, IDC_ACC_PASS));
        return;
    }
    let (paths, was_paused) = {
        let sh = lock_shared(&ui.shared);
        (sh.paths.clone(), sh.state.settings.paused)
    };
    let creds = Credentials {
        username: user.clone(),
        password: raw_pass,
    };
    if let Err(e) = save_credentials(&paths.credentials_file(), &creds) {
        message_box(
            hwnd,
            &format!("凭据保存失败：{}\n\n可能是数据目录不可写，或 Windows 当前用户加密不可用。\n原有账号没有改动，请检查后重试。", e),
            "STULink · 保存失败",
            0x30,
        );
        return;
    }
    // Do not keep the plaintext password in the window after it has been
    // handed to DPAPI and persisted.
    set_text(child(hwnd, IDC_ACC_PASS), "");
    {
        let mut sh = lock_shared(&ui.shared);
        sh.credentials = Some(creds);
        sh.credentials_error = None;
        sh.cred_revision = sh.cred_revision.wrapping_add(1);
        sh.state.username = user.clone();
        sh.state.has_account = true;
        sh.state.password_rejected = false;
        sh.state.auto_paused_until_ms = None;
        sh.state.campus_confirmed = false;
        sh.control_epoch = sh.control_epoch.wrapping_add(1);
        if was_paused {
            // A manual pause is respected; the account is still updated.
            sh.state.next_check_ms = None;
        } else {
            sh.state.status = AppStatus::Starting;
            sh.state.detail = "账号已加密保存，正在立即检查校园网并验证登录…".into();
        }
    }
    log_line(
        &paths,
        "INFO",
        "凭据已更新（DPAPI 当前用户加密，账号标识不写入日志）；已解除密码拒绝限制并重置失败计数",
    );
    if was_paused {
        wake_worker(&ui.shared);
    } else {
        request_reset_and_check(&ui.shared);
    }
    ui.refresh_views();
    DestroyWindow(hwnd);
}

unsafe fn on_clear(ui: &mut Ui, hwnd: HWND) {
    let (has, name, paths) = {
        let sh = lock_shared(&ui.shared);
        (
            sh.state.has_account,
            sh.state.username.clone(),
            sh.paths.clone(),
        )
    };
    if !has && name.is_empty() {
        message_box(
            hwnd,
            "当前没有保存的账号，无需清除。",
            "STULink · 清除已保存的账号",
            0x40,
        );
        return;
    }
    let answer = message_box(
        hwnd,
        &format!("确定清除已保存的账号“{}”吗？\n\n将删除本机的加密凭据文件，并停止自动登录；流量历史与设置会保留。\n此操作不能撤销。", name),
        "STULink · 清除已保存的账号",
        0x24 | 0x20, // MB_YESNO | MB_ICONQUESTION
    );
    if answer != 6 {
        return;
    }
    if let Err(e) = delete_credentials(&paths) {
        message_box(
            hwnd,
            &format!("清除账号失败：{}\n\n可能凭据文件被占用或数据目录不可写。请关闭占用后重试。\n如果文件已不存在，可以忽略此提示。", e),
            "STULink · 清除失败",
            0x30,
        );
        return;
    }
    set_text(child(hwnd, IDC_ACC_PASS), "");
    set_text(child(hwnd, IDC_ACC_USER), "");
    {
        let mut sh = lock_shared(&ui.shared);
        sh.credentials = None;
        sh.credentials_error = None;
        sh.cred_revision = sh.cred_revision.wrapping_add(1);
        sh.state.has_account = false;
        sh.state.username = String::new();
        sh.state.password_rejected = false;
        sh.state.auto_paused_until_ms = None;
        sh.state.campus_confirmed = false;
        sh.state.next_check_ms = None;
        if !sh.state.settings.paused {
            sh.state.status = AppStatus::NeedsAccount;
            sh.state.detail = "还没有保存校园网账号。请点击“账号与密码”填写学号和密码。".into();
        }
        sh.control_epoch = sh.control_epoch.wrapping_add(1);
    }
    log_line(
        &paths,
        "INFO",
        "用户清除已保存的账号：加密凭据文件已删除，自动登录停止；历史与设置保留",
    );
    wake_worker(&ui.shared);
    ui.refresh_views();
    DestroyWindow(hwnd);
}

pub unsafe fn on_command(ui: &mut Ui, hwnd: HWND, id: usize, code: u32, _lparam: HWND) -> LRESULT {
    if code == 0 {
        match id {
            IDC_ACC_SHOW => {
                let passw = child(hwnd, IDC_ACC_PASS);
                let style = GetWindowLongPtrW(passw, GWL_STYLE) as u32;
                let new_style = if style & ES_PASSWORD != 0 {
                    style & !ES_PASSWORD
                } else {
                    (style & !ES_MULTILINE) | ES_PASSWORD
                };
                SetWindowLongPtrW(passw, GWL_STYLE, new_style as isize);
                // ES_PASSWORD alone only sets the password character when the
                // control is created; at runtime EM_SETPASSWORDCHAR (0x00CC)
                // is what actually masks / reveals the existing text.
                let mask = if new_style & ES_PASSWORD != 0 {
                    0x25CFusize
                } else {
                    0
                };
                SendMessageW(passw, 0x00CC, mask, 0);
                let len = get_text(passw).encode_utf16().count();
                SendMessageW(passw, 0x00B1, len as WPARAM, len as LPARAM); // EM_SETSEL
                SetFocus(passw);
                InvalidateRect(passw, null(), 1);
            }
            IDC_ACC_SAVE => on_save(ui, hwnd),
            IDC_ACC_CLEAR => on_clear(ui, hwnd),
            IDC_ACC_CANCEL => {
                set_text(child(hwnd, IDC_ACC_PASS), "");
                DestroyWindow(hwnd);
            }
            _ => {}
        }
    }
    0
}
