//! Settings window. All editable behaviour lives here and is persisted only
//! after validation; the worker picks changes up immediately without restart.

use super::super::*;
use super::*;
use crate::auto_start;
use crate::engine::{lock_shared, request_reschedule, request_reset_and_check, wake_worker};
use crate::model::{parse_hhmm, Settings};
use crate::storage::{log_line, save_settings};
use windows_sys::Win32::Foundation::{HWND, LRESULT};
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;

pub const CLIENT_W: i32 = 680;
pub const CLIENT_H: i32 = 832;

unsafe fn edit(
    ui: &Ui,
    hwnd: HWND,
    id: usize,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    style_extra: u32,
) -> HWND {
    create_edit(
        hwnd,
        id,
        text,
        x,
        y,
        w,
        28,
        style_extra,
        ui.ctl_font,
        ui.hinst,
    )
}

unsafe fn fill_form(ui: &Ui, hwnd: HWND, s: &Settings) {
    let set = |id: usize, text: &str| {
        let h = child(hwnd, id);
        if !h.is_null() {
            set_text(h, text);
        }
    };
    set(IDC_SET_FAIL, &s.fail_threshold.to_string());
    set(IDC_SET_PAUSE_MIN, &s.fail_pause_minutes.to_string());
    set(IDC_SET_DAY_INT, &s.day_interval_secs.to_string());
    set(IDC_SET_NIGHT_INT, &s.night_interval_secs.to_string());
    set(IDC_SET_NIGHT_START, &s.night_start);
    set(IDC_SET_NIGHT_END, &s.night_end);
    set(IDC_SET_WARN, &s.warn_percent.to_string());
    set(IDC_SET_URGENT, &s.urgent_percent.to_string());
    set(IDC_SET_URGENT_MB, &s.urgent_remaining_mb.to_string());
    set_checked(child(hwnd, IDC_SET_PAUSED), s.paused);
    set_checked(child(hwnd, IDC_SET_NIGHT_ALLOW), s.night_allow_login);
    set_checked(child(hwnd, IDC_SET_NIGHT_RECORD), s.night_record_usage);
    set_checked(child(hwnd, IDC_SET_MORNING), s.morning_reauth);
    set_checked(child(hwnd, IDC_SET_NOTIFY), s.notify_enabled);
    set_checked(child(hwnd, IDC_SET_STARTUP), s.autostart);
    set_checked(child(hwnd, IDC_SET_FORCE_NONCAMPUS), s.force_not_campus);
    let _ = ui;
}

pub unsafe fn on_create(ui: &mut Ui, hwnd: HWND) {
    let current = {
        let sh = lock_shared(&ui.shared);
        sh.state.settings.clone()
    };
    ui.settings_draft_paused = current.paused;
    // Creation order defines Tab order.
    // Compact form grid: label 48.., input 230.., hint 350..646.
    create_checkbox(
        hwnd,
        IDC_SET_PAUSED,
        "暂停自动登录（勾选期间不执行任何自动认证）",
        48,
        100,
        590,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_FAIL,
        &current.fail_threshold.to_string(),
        156,
        132,
        52,
        0,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_PAUSE_MIN,
        &current.fail_pause_minutes.to_string(),
        428,
        132,
        56,
        0,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_DAY_INT,
        &current.day_interval_secs.to_string(),
        230,
        246,
        72,
        0,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_NIGHT_INT,
        &current.night_interval_secs.to_string(),
        230,
        276,
        72,
        0,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_NIGHT_START,
        &current.night_start,
        230,
        306,
        82,
        0,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_NIGHT_END,
        &current.night_end,
        230,
        336,
        82,
        0,
    );
    create_checkbox(
        hwnd,
        IDC_SET_NIGHT_ALLOW,
        "夜间允许自动登录",
        48,
        374,
        270,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    create_checkbox(
        hwnd,
        IDC_SET_NIGHT_RECORD,
        "夜间记录用量",
        48,
        402,
        270,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    create_checkbox(
        hwnd,
        IDC_SET_MORNING,
        "夜间结束后主动重新认证一次",
        48,
        430,
        350,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    create_checkbox(
        hwnd,
        IDC_SET_FORCE_NONCAMPUS,
        "强制按非校园网处理（不提交登录）",
        48,
        458,
        306,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_WARN,
        &current.warn_percent.to_string(),
        230,
        544,
        64,
        0,
    );
    create_checkbox(
        hwnd,
        IDC_SET_NOTIFY,
        "启用系统托盘通知",
        48,
        578,
        300,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_URGENT,
        &current.urgent_percent.to_string(),
        230,
        612,
        64,
        0,
    );
    edit(
        ui,
        hwnd,
        IDC_SET_URGENT_MB,
        &current.urgent_remaining_mb.to_string(),
        230,
        646,
        64,
        0,
    );
    create_checkbox(
        hwnd,
        IDC_SET_STARTUP,
        "随 Windows 登录自动启动",
        48,
        730,
        300,
        26,
        ui.ctl_font,
        ui.hinst,
    );
    create_owner_button(
        hwnd,
        IDC_SET_DEFAULTS,
        "恢复默认设置",
        24,
        780,
        164,
        40,
        ui.hinst,
    );
    create_owner_button(hwnd, IDC_SET_CANCEL, "取消", 462, 780, 88, 40, ui.hinst);
    create_owner_button(hwnd, IDC_SET_SAVE, "保存", 556, 780, 100, 40, ui.hinst);
    fill_form(ui, hwnd, &current);
}

unsafe fn group(hdc: HDC, p: &Palette, y: i32, h: i32, title: &str) {
    let r = RECT {
        left: 24,
        top: y,
        right: CLIENT_W - 24,
        bottom: y + h,
    };
    fill_round(hdc, &r, 10, p.card);
    stroke_round(hdc, &r, 10, p.border, px(1).max(1));
    let fonts = Fonts::new();
    draw_text(
        hdc,
        title,
        &RECT {
            left: 48,
            top: y + 8,
            right: CLIENT_W - 48,
            bottom: y + 32,
        },
        fonts.f14b,
        p.accent,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    hline(hdc, 48, y + 34, CLIENT_W - 48, p.border);
}

unsafe fn label(hdc: HDC, p: &Palette, fonts: &Fonts, text: &str, x: i32, y: i32, w: i32, h: i32) {
    draw_text(
        hdc,
        text,
        &RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        fonts.f13,
        p.text,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

unsafe fn hint(hdc: HDC, p: &Palette, fonts: &Fonts, text: &str, x: i32, y: i32, w: i32, h: i32) {
    draw_text(
        hdc,
        text,
        &RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + h,
        },
        fonts.f10,
        p.muted,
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
        "设置",
        &RECT {
            left: 24,
            top: 6,
            right: 400,
            bottom: 36,
        },
        fonts.f24b,
        p.text,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    hint(
        hdc,
        &p,
        &fonts,
        "改动在“保存”后立即生效，无需重启程序；不合法的输入不会被保存。",
        24,
        36,
        CLIENT_W - 48,
        20,
    );

    group(hdc, &p, 62, 140, "自动登录");
    label(hdc, &p, &fonts, "连续失败达到", 48, 132, 100, 28);
    label(hdc, &p, &fonts, "次后自动暂停", 214, 132, 96, 28);
    label(hdc, &p, &fonts, "失败后暂停", 340, 132, 84, 28);
    label(hdc, &p, &fonts, "分钟", 492, 132, 48, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "范围 1–20 次；门户提示操作频繁时也会自动暂停。",
        48,
        162,
        590,
        16,
    );
    hint(
        hdc,
        &p,
        &fonts,
        "失败后暂停范围 1–1440 分钟；自动暂停期间可在主面板提前恢复。",
        48,
        178,
        590,
        16,
    );

    group(hdc, &p, 210, 288, "检测与夜间");
    label(hdc, &p, &fonts, "白天采样间隔", 48, 246, 170, 28);
    label(hdc, &p, &fonts, "秒", 310, 246, 24, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "在线确认与流量采样节奏（5–1800 秒）",
        350,
        246,
        296,
        28,
    );
    label(hdc, &p, &fonts, "夜间保活间隔", 48, 276, 170, 28);
    label(hdc, &p, &fonts, "秒", 310, 276, 24, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "夜间低频保活探测（30–7200 秒）",
        350,
        276,
        296,
        28,
    );
    label(hdc, &p, &fonts, "夜间开始时间", 48, 306, 170, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "24 小时制 HH:MM，默认 23:30",
        350,
        306,
        296,
        28,
    );
    label(hdc, &p, &fonts, "夜间结束时间", 48, 336, 170, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "默认 06:33；可跨午夜，不能与开始相同",
        350,
        336,
        296,
        28,
    );
    hint(
        hdc,
        &p,
        &fonts,
        "默认关闭；开启后夜间才会主动认证。",
        360,
        374,
        286,
        26,
    );
    hint(
        hdc,
        &p,
        &fonts,
        "默认关闭；开启后夜间采样计入当天用量。",
        360,
        402,
        286,
        26,
    );
    hint(
        hdc,
        &p,
        &fonts,
        "默认开启；结束时自动重新认证一次。",
        420,
        430,
        226,
        26,
    );
    hint(
        hdc,
        &p,
        &fonts,
        "手动保险：不探测门户、不提交凭据。",
        366,
        458,
        280,
        26,
    );

    group(hdc, &p, 506, 174, "额度提醒");
    label(hdc, &p, &fonts, "已用告警百分比", 48, 544, 170, 28);
    label(hdc, &p, &fonts, "%", 302, 544, 24, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "达到即提醒；填 0 表示关闭本项",
        350,
        544,
        296,
        28,
    );
    hint(
        hdc,
        &p,
        &fonts,
        "关闭后，额度告警与首次启动托盘通知都不再显示。",
        360,
        578,
        286,
        26,
    );
    label(hdc, &p, &fonts, "紧急提醒：已用达到", 48, 612, 176, 28);
    label(hdc, &p, &fonts, "%", 302, 612, 24, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "1–100，且必须大于普通告警百分比",
        350,
        612,
        296,
        28,
    );
    label(hdc, &p, &fonts, "紧急提醒：剩余不足", 48, 646, 176, 28);
    label(hdc, &p, &fonts, "MB", 302, 646, 32, 28);
    hint(
        hdc,
        &p,
        &fonts,
        "0–1048576，0 表示关闭此提醒",
        350,
        646,
        296,
        28,
    );

    group(hdc, &p, 688, 78, "启动");
    hint(
        hdc,
        &p,
        &fonts,
        "默认关闭；绿色版移动目录后需重新保存。",
        360,
        730,
        286,
        26,
    );
}

fn parse_field(
    ui: &Ui,
    hwnd: HWND,
    id: usize,
    name: &str,
    min: u32,
    max: u32,
) -> Result<u32, String> {
    let raw = unsafe { get_text(child(hwnd, id)) };
    let trimmed = raw.trim();
    let value: u32 = trimmed.parse().map_err(|_| {
        format!(
            "“{}”必须是整数（{}–{}），当前填写为“{}”。\n\n请修改后再保存；本次没有保存任何改动。",
            name,
            min,
            max,
            if trimmed.is_empty() {
                "（空）"
            } else {
                trimmed
            }
        )
    })?;
    if value < min || value > max {
        return Err(format!(
            "“{}”必须在 {}–{} 之间，当前填写为 {}。\n\n请修改后再保存；本次没有保存任何改动。",
            name, min, max, value
        ));
    }
    let _ = ui;
    Ok(value)
}

fn collect(ui: &Ui, hwnd: HWND, current: &Settings) -> Result<Settings, String> {
    let mut s = current.clone();
    s.paused = unsafe { is_checked(child(hwnd, IDC_SET_PAUSED)) };
    s.fail_threshold = parse_field(ui, hwnd, IDC_SET_FAIL, "连续失败阈值", 1, 20)?;
    s.fail_pause_minutes = parse_field(ui, hwnd, IDC_SET_PAUSE_MIN, "失败后暂停时长", 1, 1440)?;
    s.day_interval_secs = parse_field(ui, hwnd, IDC_SET_DAY_INT, "白天采样间隔", 5, 1800)?;
    s.night_interval_secs = parse_field(ui, hwnd, IDC_SET_NIGHT_INT, "夜间保活间隔", 30, 7200)?;
    let ns = unsafe { get_text(child(hwnd, IDC_SET_NIGHT_START)) };
    let ne = unsafe { get_text(child(hwnd, IDC_SET_NIGHT_END)) };
    let nst = ns.trim();
    let net = ne.trim();
    let nsm = parse_hhmm(nst).ok_or_else(|| format!("“夜间开始时间”格式不正确：当前为“{}”。\n\n请按 24 小时制填写 HH:MM，例如 23:30。本次没有保存任何改动。", nst))?;
    let nem = parse_hhmm(net).ok_or_else(|| format!("“夜间结束时间”格式不正确：当前为“{}”。\n\n请按 24 小时制填写 HH:MM，例如 06:33。本次没有保存任何改动。", net))?;
    if nsm == nem {
        return Err("“夜间结束时间”不能等于“夜间开始时间”。\n\n请调整夜间窗口（允许跨午夜，例如 23:30–06:33）。本次没有保存任何改动。".into());
    }
    s.night_start = nst.to_string();
    s.night_end = net.to_string();
    s.night_allow_login = unsafe { is_checked(child(hwnd, IDC_SET_NIGHT_ALLOW)) };
    s.night_record_usage = unsafe { is_checked(child(hwnd, IDC_SET_NIGHT_RECORD)) };
    s.morning_reauth = unsafe { is_checked(child(hwnd, IDC_SET_MORNING)) };
    s.force_not_campus = unsafe { is_checked(child(hwnd, IDC_SET_FORCE_NONCAMPUS)) };
    s.warn_percent = parse_field(
        ui,
        hwnd,
        IDC_SET_WARN,
        "已用告警百分比（0 表示关闭）",
        0,
        99,
    )?;
    s.notify_enabled = unsafe { is_checked(child(hwnd, IDC_SET_NOTIFY)) };
    s.urgent_percent = parse_field(ui, hwnd, IDC_SET_URGENT, "紧急提醒的已用百分比", 1, 100)?;
    if s.warn_percent > 0 && s.urgent_percent <= s.warn_percent {
        return Err(format!("“紧急提醒：已用达到”应大于普通告警百分比。\n\n当前普通告警为 {}%，紧急告警为 {}%。请调整后再保存；本次没有保存任何改动。", s.warn_percent, s.urgent_percent));
    }
    s.urgent_remaining_mb = parse_field(
        ui,
        hwnd,
        IDC_SET_URGENT_MB,
        "剩余不足时的紧急提醒阈值（MB，0 表示关闭此项）",
        0,
        1_048_576,
    )?;
    s.autostart = unsafe { is_checked(child(hwnd, IDC_SET_STARTUP)) };
    s.validate()?;
    Ok(s)
}

unsafe fn on_save(ui: &mut Ui, hwnd: HWND) {
    let (paths, old, has_account, pwd_rejected, was_blocked) = {
        let sh = lock_shared(&ui.shared);
        (
            sh.paths.clone(),
            sh.state.settings.clone(),
            sh.state.has_account,
            sh.state.password_rejected,
            sh.state.settings.paused || sh.state.status == AppStatus::Paused,
        )
    };
    let next = match collect(ui, hwnd, &old) {
        Ok(v) => v,
        Err(msg) => {
            message_box(hwnd, &msg, "STULink · 输入有误，未保存", 0x30);
            return;
        }
    };
    // Update the Windows Run value first so a failure leaves both the saved
    // file and the registry at their previous values.
    if next.autostart != old.autostart {
        if let Err(e) = auto_start::set_enabled(next.autostart) {
            message_box(
                hwnd,
                &format!("无法{}开机自动启动：{}\n\n本次没有保存任何设置。请检查当前用户注册表是否可写，或稍后重试。", if next.autostart { "启用" } else { "关闭" }, e),
                "STULink · 保存失败",
                0x30,
            );
            return;
        }
    }
    if let Err(e) = save_settings(&paths, &next) {
        if next.autostart != old.autostart {
            let _ = auto_start::set_enabled(old.autostart);
        }
        message_box(
            hwnd,
            &format!("设置保存失败：{}\n\n可能是数据目录当前不可写（空间不足、被安全软件拦截或移动了绿色版目录）。\n原有设置没有改变；请检查后重试。\n数据目录：{}", e, paths.root.display()),
            "STULink · 保存失败",
            0x30,
        );
        return;
    }
    {
        let mut sh = lock_shared(&ui.shared);
        sh.state.settings = next.clone();
        sh.state.auto_paused_until_ms = None;
        if next.paused {
            sh.state.status = AppStatus::Paused;
            sh.state.detail = "自动登录已暂停（来自设置）。点击“继续自动登录”恢复巡检。".into();
            sh.state.next_check_ms = None;
        } else if was_blocked {
            sh.state.detail = "已恢复自动登录，正在按新设置安排下一次检查…".into();
            if has_account && !pwd_rejected && sh.state.status == AppStatus::Paused {
                sh.state.status = AppStatus::Starting;
            }
        }
        sh.control_epoch = sh.control_epoch.wrapping_add(1);
    }
    let changes = old.diff_summary(&next);
    log_line(
        &paths,
        "INFO",
        &format!("设置已保存并立即生效：{}", changes),
    );
    let force_changed = next.force_not_campus != old.force_not_campus;
    if next.paused {
        wake_worker(&ui.shared);
    } else if was_blocked || force_changed {
        request_reset_and_check(&ui.shared);
    } else {
        request_reschedule(&ui.shared);
    }
    ui.refresh_views();
    DestroyWindow(hwnd);
}

pub unsafe fn on_command(ui: &mut Ui, hwnd: HWND, id: usize, code: u32, _lparam: HWND) -> LRESULT {
    if code == 0 {
        match id {
            IDC_SET_SAVE => on_save(ui, hwnd),
            IDC_SET_DEFAULTS => {
                let mut defaults = Settings::default();
                defaults.paused = false;
                fill_form(ui, hwnd, &defaults);
                message_box(hwnd, "表单已恢复为默认值，但尚未保存。\n\n点击“保存”后才会生效；点“取消”则保留原设置。", "STULink · 恢复默认设置", 0x40);
            }
            IDC_SET_CANCEL => {
                DestroyWindow(hwnd);
            }
            IDC_SET_PAUSED => {
                ui.settings_draft_paused = is_checked(child(hwnd, IDC_SET_PAUSED));
            }
            _ => {}
        }
    }
    0
}
