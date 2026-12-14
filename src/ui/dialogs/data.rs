//! In-app "数据与日志" window. Nothing here opens Explorer or any external
//! file manager; the full local log and the data directory path are shown in
//! the dialog and can be copied to the clipboard.

use super::super::*;
use super::*;
use crate::engine::lock_shared;
use crate::model::{day_key, fmt_bytes, now_ms, PlanKind};
use crate::platform;
use crate::storage::{log_info, log_line, read_log_tail};
use chrono::{Local, TimeZone};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow;

pub const CLIENT_W: i32 = 840;
pub const CLIENT_H: i32 = 880;
const ES_MULTILINE: u32 = 0x0004;
const ES_AUTOVSCROLL: u32 = 0x0040;
const ES_READONLY: u32 = 0x0800;

fn short_time(ms: i64) -> String {
    if ms <= 0 {
        return "—".into();
    }
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|d| d.format("%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".into())
}

fn base_text(q: &QuotaInfo) -> String {
    match q.plan {
        PlanKind::Metered => q.base_bytes.map(fmt_bytes).unwrap_or_else(|| "未知".into()),
        PlanKind::Unlimited => "不限量".into(),
        PlanKind::Zero => "未订阅或额度为 0".into(),
        PlanKind::Unknown => "未知".into(),
    }
}

fn addon_text(q: &QuotaInfo) -> String {
    match q.addon_bytes {
        Some(0) => "0 B（当天无加购或赠送）".into(),
        Some(b) => {
            if q.addon_note.trim().is_empty() {
                fmt_bytes(b)
            } else {
                format!("{}（{}）", fmt_bytes(b), q.addon_note)
            }
        }
        None => "未知".into(),
    }
}

fn total_text(q: &QuotaInfo) -> String {
    match q.plan {
        PlanKind::Unlimited => "不限量".into(),
        PlanKind::Zero => "未订阅或额度为 0".into(),
        _ => q
            .total_bytes
            .map(fmt_bytes)
            .unwrap_or_else(|| "未知".into()),
    }
}

fn remaining_text(q: &QuotaInfo) -> String {
    match q.plan {
        PlanKind::Unlimited => "不限量".into(),
        PlanKind::Zero => "未订阅或额度为 0".into(),
        _ => match q.remaining() {
            Some(r) => fmt_bytes(r),
            None => "未知".into(),
        },
    }
}

fn tail_lines(text: &str, max_lines: usize, max_chars: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let mut out = lines[start..].join("\r\n");
    if out.chars().count() > max_chars {
        let total = out.chars().count();
        out = out.chars().skip(total - max_chars).collect();
        if let Some(pos) = out.find("\r\n") {
            out = out[pos + 2..].to_string();
        }
    }
    out
}

pub unsafe fn on_create(ui: &mut Ui, hwnd: HWND) {
    ui.data_initialized = false;
    // A multiline read-only EDIT behaves like a read-only log viewer while
    // remaining a native control (keyboard selection and scrolling work).
    let log = create_edit(
        hwnd,
        IDC_LOG_VIEW,
        "",
        24,
        568,
        792,
        240,
        ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY | WS_VSCROLL | 0x00100000, // WS_HSCROLL
        ui.mono_font,
        ui.hinst,
    );
    if !log.is_null() {
        SendMessageW(log, 0x00C5, 200_000, 0); // EM_SETLIMITTEXT
    }
    apply_log_theme(hwnd, ui.dark);
    create_owner_button(hwnd, IDC_DATA_REFRESH, "刷新", 24, 828, 92, 42, ui.hinst);
    create_owner_button(
        hwnd,
        IDC_DATA_COPY_DIR,
        "复制数据目录",
        128,
        828,
        150,
        42,
        ui.hinst,
    );
    create_owner_button(
        hwnd,
        IDC_DATA_COPY_LOG,
        "复制日志路径",
        290,
        828,
        150,
        42,
        ui.hinst,
    );
    create_owner_button(hwnd, IDC_DATA_CLOSE, "关闭", 716, 828, 100, 42, ui.hinst);
    refresh(ui);
}

/// Ask the native EDIT's theme to use dark scrollbars/gutter where supported.
pub unsafe fn apply_log_theme(hwnd: HWND, dark: bool) {
    let log = child(hwnd, IDC_LOG_VIEW);
    if !log.is_null() {
        let name = if dark {
            wide("DarkMode_Explorer")
        } else {
            wide("Explorer")
        };
        SetWindowTheme(log, name.as_ptr(), null());
    }
}

pub unsafe fn refresh(ui: &mut Ui) {
    let hwnd = ui.data;
    if hwnd.is_null() || IsWindow(hwnd) == 0 {
        return;
    }
    let tail = {
        let sh = lock_shared(&ui.shared);
        let paths = sh.paths.clone();
        let tail = tail_lines(&read_log_tail(&paths, 48 * 1024), 140, 22_000);
        tail
    };
    let log = child(hwnd, IDC_LOG_VIEW);
    if !log.is_null() {
        let text = if tail.is_empty() {
            "（今天还没有运行日志；程序开始巡检或执行操作后会写入。）".to_string()
        } else {
            tail
        };
        set_text(log, &text);
        let len = text.encode_utf16().count();
        SendMessageW(log, 0x00B1, len as WPARAM, len as LPARAM); // EM_SETSEL → scroll to newest
    }
    ui.data_snapshot = ui.data_snapshot.wrapping_add(1);
    ui.data_initialized = true;
    InvalidateRect(hwnd, null(), 1);
    UpdateWindow(hwnd);
}

unsafe fn small_label(hdc: HDC, fonts: &Fonts, p: &Palette, text: &str, x: i32, y: i32) {
    draw_text(
        hdc,
        text,
        &RECT {
            left: x,
            top: y,
            right: x + 330,
            bottom: y + 18,
        },
        fonts.f10,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
}

unsafe fn value_line(
    hdc: HDC,
    fonts: &Fonts,
    _p: &Palette,
    text: &str,
    x: i32,
    y: i32,
    w: i32,
    color: u32,
) {
    draw_text(
        hdc,
        text,
        &RECT {
            left: x,
            top: y,
            right: x + w,
            bottom: y + 30,
        },
        fonts.f18b,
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
    let (state, paths) = {
        let sh = lock_shared(&ui.shared);
        (sh.state.clone(), sh.paths.clone())
    };
    let linfo = log_info(&paths);
    draw_text(
        hdc,
        "数据与日志",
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
    draw_text(
        hdc,
        "所有数据只保存在本机；窗口打开时随状态变化自动刷新。",
        &RECT {
            left: 24,
            top: 50,
            right: 780,
            bottom: 72,
        },
        fonts.f11,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );

    let card = RECT {
        left: 24,
        top: 78,
        right: CLIENT_W - 24,
        bottom: 330,
    };
    fill_round(hdc, &card, 12, p.card);
    stroke_round(hdc, &card, 12, p.border, px(1).max(1));

    let today = day_key(now_ms());
    let q = state.quota.as_ref().filter(|q| q.date == today);
    let qtext = |f: &dyn Fn(&QuotaInfo) -> String| -> String {
        match q {
            Some(v) => f(v),
            None => "今日暂无有效采样".into(),
        }
    };
    // Row 1
    small_label(hdc, &fonts, &p, "当前状态", 44, 88);
    small_label(hdc, &fonts, &p, "今日已用", 432, 88);
    value_line(
        hdc,
        &fonts,
        &p,
        status_label(state.status),
        44,
        106,
        360,
        p.accent,
    );
    value_line(
        hdc,
        &fonts,
        &p,
        &qtext(&|v| v.used_bytes.map(fmt_bytes).unwrap_or_else(|| "未知".into())),
        432,
        106,
        360,
        p.text,
    );
    // Row 2
    small_label(hdc, &fonts, &p, "套餐额度", 44, 142);
    small_label(hdc, &fonts, &p, "加购流量（当日）", 432, 142);
    value_line(hdc, &fonts, &p, &qtext(&base_text), 44, 160, 360, p.text);
    value_line(
        hdc,
        &fonts,
        &p,
        &qtext(&addon_text),
        432,
        160,
        360,
        p.accent,
    );
    // Row 3
    small_label(hdc, &fonts, &p, "合计额度", 44, 196);
    small_label(hdc, &fonts, &p, "今日剩余", 432, 196);
    value_line(hdc, &fonts, &p, &qtext(&total_text), 44, 214, 360, p.text);
    value_line(
        hdc,
        &fonts,
        &p,
        &qtext(&remaining_text),
        432,
        214,
        360,
        p.text,
    );
    // Row 4
    small_label(hdc, &fonts, &p, "数据更新时间", 44, 250);
    small_label(hdc, &fonts, &p, "当前用户名", 432, 250);
    let upd = q
        .map(|v| v.updated_ms)
        .unwrap_or(state.last_checked_ms.unwrap_or(0));
    value_line(hdc, &fonts, &p, &short_time(upd), 44, 268, 240, p.text);
    value_line(
        hdc,
        &fonts,
        &p,
        if state.username.is_empty() {
            "未保存账号"
        } else {
            &state.username
        },
        432,
        268,
        360,
        p.text,
    );
    let detail = format!("说明：{}", state.detail);
    draw_text(
        hdc,
        &detail,
        &RECT {
            left: 44,
            top: 300,
            right: CLIENT_W - 44,
            bottom: 322,
        },
        fonts.f10,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );

    // Recent authentication records (newest first).
    draw_text(
        hdc,
        "最近认证记录",
        &RECT {
            left: 24,
            top: 344,
            right: 400,
            bottom: 370,
        },
        fonts.f14b,
        p.text,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let head_f = fonts.f10b;
    draw_text(
        hdc,
        "时间",
        &RECT {
            left: 28,
            top: 374,
            right: 172,
            bottom: 394,
        },
        head_f,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    draw_text(
        hdc,
        "类型",
        &RECT {
            left: 176,
            top: 374,
            right: 252,
            bottom: 394,
        },
        head_f,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    draw_text(
        hdc,
        "结果",
        &RECT {
            left: 256,
            top: 374,
            right: 380,
            bottom: 394,
        },
        head_f,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    draw_text(
        hdc,
        "消息",
        &RECT {
            left: 386,
            top: 374,
            right: 802,
            bottom: 394,
        },
        head_f,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX,
    );
    let recs = state.history.recent_auth(4);
    if recs.is_empty() {
        draw_text(
            hdc,
            "暂无认证记录。完成一次检查或登录后，这里会显示时间、类型、结果和消息。",
            &RECT {
                left: 28,
                top: 398,
                right: 802,
                bottom: 422,
            },
            fonts.f11,
            p.muted,
            DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
    } else {
        for (i, rec) in recs.iter().enumerate() {
            let y = 394 + i as i32 * 26;
            let bad = rec.result.contains("失败")
                || rec.result.contains("拒绝")
                || rec.result.contains("错误");
            let good = rec.result.contains("成功")
                || rec.result.contains("在线")
                || rec.result.contains("已连接");
            let row_color = if bad {
                p.danger
            } else if good {
                p.ok
            } else {
                p.text
            };
            draw_text(
                hdc,
                &short_time(rec.ts),
                &RECT {
                    left: 28,
                    top: y,
                    right: 172,
                    bottom: y + 24,
                },
                fonts.f11,
                p.text,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            draw_text(
                hdc,
                &rec.kind,
                &RECT {
                    left: 176,
                    top: y,
                    right: 252,
                    bottom: y + 24,
                },
                fonts.f11,
                p.text,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            draw_text(
                hdc,
                &rec.result,
                &RECT {
                    left: 256,
                    top: y,
                    right: 380,
                    bottom: y + 24,
                },
                fonts.f11b,
                row_color,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            draw_text(
                hdc,
                &rec.message,
                &RECT {
                    left: 386,
                    top: y,
                    right: 802,
                    bottom: y + 24,
                },
                fonts.f11,
                p.muted,
                DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
    // Data directory path (always fully visible or ellipsized; copy button is next to it).
    let dir_text = format!("数据目录：{}", paths.root.display());
    draw_text(
        hdc,
        &dir_text,
        &RECT {
            left: 24,
            top: 510,
            right: 812,
            bottom: 530,
        },
        fonts.f11,
        p.text,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    let fname = linfo.path.rsplit(['\\', '/']).next().unwrap_or("运行日志");
    let meta_text = format!(
        "运行日志：{} · 大小 {} · 更新时间 {}（最新的记录在末尾）",
        fname,
        fmt_bytes(linfo.size),
        if linfo.updated_ms > 0 {
            short_time(linfo.updated_ms)
        } else {
            "—".into()
        }
    );
    draw_text(
        hdc,
        &meta_text,
        &RECT {
            left: 24,
            top: 534,
            right: 812,
            bottom: 554,
        },
        fonts.f11,
        p.muted,
        DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
}

pub unsafe fn on_command(ui: &mut Ui, hwnd: HWND, id: usize, code: u32) -> LRESULT {
    if code == 0 {
        match id {
            IDC_DATA_REFRESH => refresh(ui),
            IDC_DATA_COPY_DIR => {
                let (paths, text) = {
                    let sh = lock_shared(&ui.shared);
                    (sh.paths.clone(), sh.paths.root.display().to_string())
                };
                match platform::copy_text(hwnd, &text) {
                    Ok(()) => {
                        log_line(
                            &paths,
                            "INFO",
                            "用户操作：在“数据与日志”中复制数据目录路径到剪贴板",
                        );
                        message_box(
                            hwnd,
                            "数据目录路径已复制到剪贴板。",
                            "STULink · 已复制",
                            0x40,
                        );
                    }
                    Err(e) => {
                        message_box(hwnd, &format!("复制数据目录路径失败：{}\n\n可以关闭后重试，或手动查看上方显示的数据目录。", e), "STULink · 复制失败", 0x30);
                    }
                }
            }
            IDC_DATA_COPY_LOG => {
                let paths = lock_shared(&ui.shared).paths.clone();
                let path = log_info(&paths).path;
                match platform::copy_text(hwnd, &path) {
                    Ok(()) => {
                        log_line(
                            &paths,
                            "INFO",
                            "用户操作：在“数据与日志”中复制日志文件路径到剪贴板",
                        );
                        message_box(
                            hwnd,
                            &format!("日志文件路径已复制到剪贴板：\n{}", path),
                            "STULink · 已复制",
                            0x40,
                        );
                    }
                    Err(e) => {
                        message_box(
                            hwnd,
                            &format!("复制日志路径失败：{}\n\n请稍后重试。", e),
                            "STULink · 复制失败",
                            0x30,
                        );
                    }
                }
            }
            IDC_DATA_CLOSE => {
                DestroyWindow(hwnd);
            }
            _ => {}
        }
    }
    0
}
