use crate::model::{
    day_key, fmt_bytes, now_ms, AppState, AppStatus, AuthRecord, DailyRecord, PlanKind, QuotaInfo,
    Settings, MIB,
};
use crate::platform::{
    load_credentials, register_network_wake_thread, take_network_changed, Credentials,
};
use crate::portal::{
    build_quota, fetch_flux_with_addons, probe_campus, split_addons, submit_login, submit_logout,
    CampusProbe, FluxOutcome, LoginOutcome, PortalClient,
};
use crate::storage::{load_history, load_settings, log_line, save_history, save_settings, Paths};
use chrono::{Local, TimeZone, Timelike};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle, Thread};
use std::time::Duration;

pub type SharedRef = Arc<Mutex<Shared>>;

pub struct Shared {
    pub paths: Paths,
    pub state: AppState,
    pub credentials: Option<Credentials>,
    pub cred_revision: u64,
    pub credentials_error: Option<String>,
    pub control_epoch: u64,
    pub force_check: bool,
    pub reset_failures: bool,
    pub reschedule: bool,
    pub shutting_down: bool,
    pub worker_thread: Option<Thread>,
}

pub fn lock_shared(shared: &SharedRef) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|p| p.into_inner())
}

pub fn initialize_shared() -> (SharedRef, Vec<String>) {
    let paths = Paths::discover();
    crate::logger::set_crash_log_dir(&paths.logs_dir());
    if let Some(reason) = &paths.fallback_reason {
        log_line(&paths, "WARN", &format!("数据目录回退：{}", reason));
    } else if paths.explicit {
        log_line(
            &paths,
            "INFO",
            &format!(
                "数据目录：按用户指定位置（STULINK_DATA_DIR）使用 {}",
                paths.root.display()
            ),
        );
    }
    let mut notes = Vec::new();
    let settings = load_settings(&paths);
    let history = load_history(&paths);
    let creds = match load_credentials(&paths.credentials_file()) {
        Ok(c) => c,
        Err(e) => {
            notes.push(e.clone());
            None
        }
    };
    let username = creds
        .as_ref()
        .map(|c| c.username.clone())
        .unwrap_or_default();
    let has_account = creds.is_some();
    let first_run = !settings.welcome_shown;
    let mut state = AppState::new(settings, history, has_account, username, first_run);
    state.data_dir_fallback = paths.fallback_reason.clone();
    if !has_account {
        // `AppState::new` leaves status Starting; the worker refines it on its
        // first control pass. No account is surfaced immediately as well.
        state.status = AppStatus::NeedsAccount;
        state.detail = "还没有保存校园网账号。请点击“账号与密码”填写学号和密码。".into();
    }
    let credentials_error = notes.first().cloned();
    let shared = Arc::new(Mutex::new(Shared {
        paths,
        state,
        credentials: creds,
        cred_revision: 1,
        credentials_error,
        control_epoch: 0,
        force_check: false,
        reset_failures: false,
        reschedule: false,
        shutting_down: false,
        worker_thread: None,
    }));
    (shared, notes)
}

pub fn wake_worker(shared: &SharedRef) {
    let t = lock_shared(shared).worker_thread.clone();
    if let Some(t) = t {
        t.unpark();
    }
}

pub fn request_check(shared: &SharedRef) {
    {
        let mut sh = lock_shared(shared);
        sh.force_check = true;
        sh.control_epoch = sh.control_epoch.wrapping_add(1);
    }
    wake_worker(shared);
}

pub fn request_reschedule(shared: &SharedRef) {
    {
        let mut sh = lock_shared(shared);
        sh.reschedule = true;
        sh.control_epoch = sh.control_epoch.wrapping_add(1);
    }
    wake_worker(shared);
}

pub fn request_reset_and_check(shared: &SharedRef) {
    {
        let mut sh = lock_shared(shared);
        sh.reset_failures = true;
        sh.force_check = true;
        sh.control_epoch = sh.control_epoch.wrapping_add(1);
    }
    wake_worker(shared);
}

pub fn shutdown_worker(shared: &SharedRef, join: Option<JoinHandle<()>>) {
    {
        let mut sh = lock_shared(shared);
        sh.shutting_down = true;
    }
    wake_worker(shared);
    if let Some(j) = join {
        let _ = j.join();
    }
}

pub fn spawn_worker(shared: &SharedRef) -> Result<JoinHandle<()>, String> {
    let s = shared.clone();
    let handle = thread::Builder::new()
        .name("stulink-worker".into())
        .spawn(move || worker_loop(s))
        .map_err(|e| format!("无法启动后台巡检线程：{}", e))?;
    let t = handle.thread().clone();
    lock_shared(shared).worker_thread = Some(t.clone());
    register_network_wake_thread(t);
    Ok(handle)
}

fn fmt_time_hm(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|d| d.format("%H:%M").to_string())
        .unwrap_or_else(|| "--:--".into())
}

fn minute_of_day(now: i64) -> u32 {
    Local
        .timestamp_millis_opt(now)
        .single()
        .map(|d| d.time().hour() * 60 + d.time().minute())
        .unwrap_or(12 * 60)
}

fn safe_msg(s: &str) -> String {
    // Portal text is untrusted: keep it single-line, printable, and bounded
    // before it reaches a log, history record, or the UI.
    let mut out = String::new();
    for ch in s.chars() {
        if out.chars().count() >= 180 {
            break;
        }
        if ch == '\r' || ch == '\n' || ch == '\t' {
            out.push(' ');
        } else if !ch.is_control() {
            out.push(ch);
        }
    }
    out.trim().to_string()
}

/// Logs are diagnostic; they do not need a full student identifier.
fn mask_account(s: &str) -> String {
    let chars: Vec<char> = s.trim().chars().collect();
    if chars.is_empty() {
        "未提供".into()
    } else if chars.len() <= 3 {
        "***".into()
    } else {
        format!("***{}", chars[chars.len() - 2..].iter().collect::<String>())
    }
}

/// A portal session counts as the saved user's session only when userflux names
/// that same account. Network reachability or an anonymous session is not enough.
fn session_belongs_to_credentials(expected: &str, actual: &str) -> bool {
    let e = expected.trim();
    let a = actual.trim();
    !e.is_empty() && !a.is_empty() && e.eq_ignore_ascii_case(a)
}

/// Exponential backoff for failed/unconfirmed logins. The first retry waits
/// twice the normal daytime interval; every further consecutive failure doubles
/// it, capped at max(interval, 30 minutes).
pub fn login_backoff_ms(fail_count: u32, day_interval_secs: u32) -> i64 {
    let base = (day_interval_secs.max(15) as i64) * 1000;
    let shift = fail_count.min(8);
    let scaled = base.saturating_mul(1i64 << shift);
    scaled.min(base.max(30 * 60 * 1000)).max(base)
}

pub fn query_backoff_ms(fail_count: u32, day_interval_secs: u32) -> i64 {
    login_backoff_ms(fail_count, day_interval_secs)
}

fn notify_state() {
    crate::ui::on_state_changed();
}

/// Minimum gap between automatic credential submissions. Manual “立即检查”
/// remains an explicit one-shot user override.
pub const MIN_AUTO_LOGIN_INTERVAL_MS: i64 = 30 * 60 * 1000;

/// Remaining cooldown before another automatic credential submission.
/// A missing timestamp means this worker has not submitted since starting.
pub fn auto_login_cooldown_remaining_ms(last_attempt_ms: Option<i64>, now: i64) -> i64 {
    match last_attempt_ms {
        Some(last) => last
            .saturating_add(MIN_AUTO_LOGIN_INTERVAL_MS)
            .saturating_sub(now)
            .max(0),
        None => 0,
    }
}

fn emit_balloon(shared: &SharedRef, title: &str, body: &str) {
    let (enabled, paths) = {
        let sh = lock_shared(shared);
        (sh.state.settings.notify_enabled, sh.paths.clone())
    };
    if !enabled {
        return;
    }
    let ok = crate::ui::notify_balloon(title, body);
    if ok {
        log_line(&paths, "INFO", &format!("通知已提交界面线程：{} — {}", title, body));
    } else {
        log_line(
            &paths,
            "WARN",
            &format!("通知提交失败（界面线程不可用）：{}（{}）", title, body),
        );
    }
}

fn append_auth(sh: &mut Shared, kind: &str, result: &str, message: &str, ts: i64) {
    let rec = AuthRecord {
        ts,
        kind: kind.to_string(),
        result: result.to_string(),
        message: safe_msg(message),
    };
    sh.state.history.push_auth(rec);
    if let Err(e) = save_history(&sh.paths, &sh.state.history) {
        log_line(&sh.paths, "ERROR", &format!("保存认证记录失败：{}", e));
    }
}

mod worker_note {
    // Kept as a module so future test-only hooks can be added without changing
    // the public engine API.
}

fn worker_loop(shared: SharedRef) {
    let watch_paths = lock_shared(&shared).paths.clone();
    let _network_watch = crate::platform::NetworkWatcher::start(&watch_paths);
    let mut prev_night = {
        let sh = lock_shared(&shared);
        let now = now_ms();
        sh.state.settings.is_night(minute_of_day(now))
    };
    let mut last_tick_started: i64 = 0;
    let mut next_check: Option<i64> = None;
    let mut fail_count: u32 = 0;
    let mut transient_count: u32 = 0;
    let mut auto_paused_until: Option<i64> = None;
    let mut last_login_attempt_ms: Option<i64> = None;
    let mut pending_morning = false;
    // True after a portal probe proved that we are off campus. Unlike the
    // manual pause this is cleared automatically on a Windows network change.
    let mut network_paused = false;

    // One-time first-run balloon, then persist that it has been shown.
    {
        let first_run = {
            let sh = lock_shared(&shared);
            !sh.state.settings.welcome_shown
        };
        if first_run {
            let notify = {
                let sh = lock_shared(&shared);
                sh.state.settings.notify_enabled
            };
            if notify {
                let ok = crate::ui::notify_balloon(
                    "STULink 已在后台运行",
                    "可在任务栏右下角“^”溢出区找到并固定图标；右键托盘图标可暂停自动登录或退出。",
                );
                let sh = lock_shared(&shared);
                log_line(
                    &sh.paths,
                    if ok { "INFO" } else { "WARN" },
                    if ok {
                        "首次启动提示：已提交界面线程通过托盘气泡展示"
                    } else {
                        "首次启动提示提交失败：界面线程不可用"
                    },
                );
            } else {
                let sh = lock_shared(&shared);
                log_line(&sh.paths, "INFO", "首次启动提示未发送：桌面通知已关闭");
            }
            let mut sh = lock_shared(&shared);
            sh.state.settings.welcome_shown = true;
            sh.state.first_run = false;
            if let Err(e) = save_settings(&sh.paths, &sh.state.settings) {
                log_line(&sh.paths, "WARN", &format!("保存首次运行标记失败：{}", e));
            }
        }
    }

    loop {
        let now = now_ms();
        let network_event = take_network_changed();
        let (settings, has_account, pwd_rejected, stopping, force, reset, reschedule) = {
            let sh = lock_shared(&shared);
            (
                sh.state.settings.clone(),
                sh.state.has_account,
                sh.state.password_rejected,
                sh.shutting_down,
                sh.force_check,
                sh.reset_failures,
                sh.reschedule,
            )
        };
        if stopping {
            break;
        }
        {
            let mut sh = lock_shared(&shared);
            sh.force_check = false;
            sh.reset_failures = false;
            sh.reschedule = false;
        }
        let paths = lock_shared(&shared).paths.clone();
        if reset {
            fail_count = 0;
            transient_count = 0;
            auto_paused_until = None;
            pending_morning = false;
            last_login_attempt_ms = None;
            last_tick_started = 0;
            next_check = None;
            network_paused = false;
            let mut sh = lock_shared(&shared);
            sh.state.auto_paused_until_ms = None;
        }
        // Wi-Fi association, hotspot switching and Ethernet link changes all
        // raise an IP interface notification. Probe once on the transition;
        // while off campus no periodic schedule is kept.
        let network_wake = network_event && !settings.paused && has_account && !pwd_rejected;
        if network_wake {
            log_line(
                &paths,
                "INFO",
                "网络变化：检测到 Windows 网络接口变更，重新识别校园网环境（有线/Wi-Fi/热点均适用）",
            );
            if network_paused {
                network_paused = false;
                next_check = Some(now);
            }
        }
        // A manual check is an explicit one-shot override of the off-campus
        // park (useful right after connecting to Wi-Fi or a hotspot change).
        // If the portal still cannot be reached, perform_check parks again.
        if force && network_paused {
            network_paused = false;
            next_check = Some(now);
            log_line(
                &paths,
                "INFO",
                "用户操作：在“非校园网”暂停状态下立即检查一次校园网环境（不跳过校园网判定）",
            );
        }

        let night = settings.is_night(minute_of_day(now));
        if night != prev_night {
            if night {
                log_line(
                    &paths,
                    "INFO",
                    &format!(
                        "进入夜间窗口 {}–{}：降低保活频率为 {} 秒；夜间允许登录={}；夜间记录用量={}",
                        settings.night_start,
                        settings.night_end,
                        settings.night_interval_secs,
                        settings.night_allow_login,
                        settings.night_record_usage
                    ),
                );
                let cap = now + settings.night_interval_secs as i64 * 1000;
                next_check = Some(next_check.map(|t| t.max(now).min(cap)).unwrap_or(now));
            } else {
                log_line(
                    &paths,
                    "INFO",
                    &format!(
                        "离开夜间窗口 {}–{}：恢复白天采样间隔 {} 秒；白天允许自动登录；今日流量记录={}",
                        settings.night_start,
                        settings.night_end,
                        settings.day_interval_secs,
                        if settings.night_record_usage { "夜间继续" } else { "恢复白天记录" }
                    ),
                );
                if settings.morning_reauth && has_account && !pwd_rejected && !settings.paused {
                    pending_morning = true;
                    next_check = Some(now);
                    log_line(
                        &paths,
                        "INFO",
                        "夜间结束：按设置安排一次主动重新认证（先注销旧会话，再登录并核验）",
                    );
                } else {
                    next_check = Some(now);
                }
            }
            prev_night = night;
        }

        let mut active = true;
        if settings.paused {
            active = false;
            network_paused = false;
            next_check = None;
            pending_morning = false;
            let mut sh = lock_shared(&shared);
            if sh.state.status != AppStatus::Paused
                || !sh.state.detail.starts_with("自动登录已暂停")
            {
                sh.state.status = AppStatus::Paused;
                sh.state.detail = "自动登录已暂停。点击“继续自动登录”恢复巡检。".into();
            }
            sh.state.next_check_ms = None;
        } else if !has_account {
            active = false;
            network_paused = false;
            next_check = None;
            pending_morning = false;
            let mut sh = lock_shared(&shared);
            sh.state.status = AppStatus::NeedsAccount;
            sh.state.detail = "还没有保存校园网账号。请点击“账号与密码”填写学号和密码。".into();
            sh.state.next_check_ms = None;
            sh.state.campus_confirmed = false;
        } else if pwd_rejected {
            active = false;
            network_paused = false;
            next_check = None;
            pending_morning = false;
            let mut sh = lock_shared(&shared);
            sh.state.status = AppStatus::PasswordRejected;
            if !sh.state.detail.contains("密码") {
                sh.state.detail =
                    "门户拒绝了当前密码。请点击“账号与密码”更新密码；新密码保存后会立即重试。"
                        .into();
            }
            sh.state.next_check_ms = None;
        } else if let Some(until) = auto_paused_until {
            if now < until {
                active = false;
                next_check = None;
                pending_morning = false;
                let mut sh = lock_shared(&shared);
                sh.state.auto_paused_until_ms = Some(until);
                if !(sh.state.status == AppStatus::Paused && sh.state.detail.contains("自动暂停"))
                {
                    sh.state.status = AppStatus::Paused;
                    sh.state.detail = format!(
                        "连续失败后已自动暂停至 {}。点击“继续自动登录”可提前恢复。",
                        fmt_time_hm(until)
                    );
                }
                sh.state.next_check_ms = None;
            } else {
                auto_paused_until = None;
                fail_count = 0;
                transient_count = 0;
                lock_shared(&shared).state.auto_paused_until_ms = None;
                next_check = Some(now);
                log_line(&paths, "INFO", "自动暂停时间结束，恢复巡检");
            }
        } else if network_paused {
            // Off campus: stay parked until Windows reports a network change
            // or the user explicitly presses 立即检查. Never submit credentials.
            active = false;
            next_check = None;
            pending_morning = false;
            let mut sh = lock_shared(&shared);
            sh.state.next_check_ms = None;
            sh.state.auto_paused_until_ms = None;
        }

        if active {
            if force {
                next_check = Some(now);
            } else if network_wake
                && fail_count == 0
                && transient_count == 0
                && auto_login_cooldown_remaining_ms(last_login_attempt_ms, now) == 0
            {
                // Debounce bursts of interface notifications during DHCP setup.
                next_check = Some(now.max(last_tick_started + 1500));
            } else if reschedule {
                let interval = settings.effective_interval_secs(night) as i64 * 1000;
                next_check = Some(now + interval);
            }
            if next_check.is_none() {
                next_check = Some(now);
            }
            let due = next_check.unwrap_or(now);
            if now >= due {
                last_tick_started = now;
                let pending_now = pending_morning;
                let res = perform_check(
                    &shared,
                    pending_now,
                    &mut fail_count,
                    &mut transient_count,
                    &mut auto_paused_until,
                    &mut last_login_attempt_ms,
                    force,
                    night,
                );
                pending_morning = false;
                let after = now_ms();
                match res {
                    TickResult::Next(delay_ms) => {
                        next_check = Some(after + delay_ms.max(1000));
                    }
                    TickResult::Paused => {
                        next_check = None;
                    }
                    TickResult::NetworkPaused => {
                        network_paused = true;
                        fail_count = 0;
                        transient_count = 0;
                        auto_paused_until = None;
                        next_check = None;
                    }
                    TickResult::Aborted => {
                        next_check = Some(after + 500);
                    }
                }
            }
            {
                let mut sh = lock_shared(&shared);
                sh.state.next_check_ms = next_check;
                sh.state.auto_paused_until_ms = auto_paused_until;
                sh.state.night_active = night;
            }
        } else {
            let mut sh = lock_shared(&shared);
            sh.state.next_check_ms = None;
            sh.state.auto_paused_until_ms = auto_paused_until;
            sh.state.night_active = night;
        }
        notify_state();
        let wait_ms: Option<u64> = if active {
            next_check.map(|due| (due - now_ms()).max(0) as u64)
        } else if !settings.paused && has_account && !pwd_rejected {
            // While automatically paused the worker must still wake up at the
            // planned resume instant; otherwise it would sleep forever.
            auto_paused_until
                .filter(|until| *until > now_ms())
                .map(|until| (until - now_ms()).max(0) as u64)
        } else {
            None
        };
        match wait_ms {
            Some(ms) => thread::park_timeout(Duration::from_millis(ms.saturating_add(5))),
            None => thread::park(),
        }
    }
    let paths = lock_shared(&shared).paths.clone();
    log_line(&paths, "INFO", "后台巡检线程已停止");
    let _ = last_tick_started;
}

#[derive(Debug)]
enum TickResult {
    /// Schedule the next check after this many milliseconds.
    Next(i64),
    /// No next check: password rejected or automatically paused.
    Paused,
    /// Portal is unreachable or is not the campus portal. Park until a network
    /// interface change (or a manual check), without counting login failures.
    NetworkPaused,
    /// State changed mid-request (credentials cleared/changed or paused).
    Aborted,
}

enum QuotaOutcome {
    Applied(Vec<(String, String)>),
    Unknown(String),
    Stale,
}

fn handle_query_failure(
    shared: &SharedRef,
    settings: &Settings,
    cred_rev: u64,
    transient_count: &mut u32,
    message: &str,
    now: i64,
) -> TickResult {
    if lock_shared(shared).cred_revision != cred_rev {
        return TickResult::Aborted;
    }
    *transient_count = transient_count.saturating_add(1);
    let delay = query_backoff_ms(*transient_count, settings.day_interval_secs);
    let paths = lock_shared(shared).paths.clone();
    log_line(
        &paths,
        "WARN",
        &format!(
            "查询失败（第 {} 次）：{}；{} 毫秒后重试",
            *transient_count,
            safe_msg(message),
            delay
        ),
    );
    let mut sh = lock_shared(shared);
    if sh.cred_revision != cred_rev {
        return TickResult::Aborted;
    }
    sh.state.status = AppStatus::QueryFailed;
    sh.state.detail = format!("{}；稍后自动重试。", safe_msg(message));
    sh.state.last_checked_ms = Some(now);
    if let Some(q) = sh.state.quota.as_mut() {
        // Do not advance the quota's own update time: the old reading may be stale.
        let _ = q;
    }
    drop(sh);
    notify_state();
    TickResult::Next(delay)
}

fn handle_password_rejected(
    shared: &SharedRef,
    cred_rev: u64,
    portal_msg: &str,
    now: i64,
    kind: &str,
) -> TickResult {
    if lock_shared(shared).cred_revision != cred_rev {
        return TickResult::Aborted;
    }
    let paths = lock_shared(shared).paths.clone();
    let msg = safe_msg(portal_msg);
    log_line(
        &paths,
        "WARN",
        &format!(
            "登录结果：密码被门户拒绝（{}）；停止自动重试，等待用户更新密码",
            msg
        ),
    );
    {
        let mut sh = lock_shared(shared);
        if sh.cred_revision != cred_rev {
            return TickResult::Aborted;
        }
        sh.state.password_rejected = true;
        sh.state.auto_paused_until_ms = None;
        sh.state.status = AppStatus::PasswordRejected;
        sh.state.detail = format!(
            "门户明确返回密码错误：{}。请点击“账号与密码”更新密码；在此之前不会自动重试。",
            msg
        );
        sh.state.next_check_ms = None;
        sh.state.last_checked_ms = Some(now);
        append_auth(&mut sh, kind, "密码被门户拒绝", &msg, now);
    }
    emit_balloon(
        shared,
        "STULink 需要更新密码",
        "门户拒绝了当前密码，自动登录已停止。请打开 STULink 的“账号与密码”更新密码。",
    );
    notify_state();
    TickResult::Paused
}

fn handle_login_failure(
    shared: &SharedRef,
    settings: &Settings,
    cred_rev: u64,
    fail_count: &mut u32,
    transient_count: &mut u32,
    auto_paused_until: &mut Option<i64>,
    reason: &str,
    now: i64,
) -> TickResult {
    {
        if lock_shared(shared).cred_revision != cred_rev {
            return TickResult::Aborted;
        }
    }
    *fail_count = fail_count.saturating_add(1);
    *transient_count = 0;
    let paths = lock_shared(shared).paths.clone();
    let reason = safe_msg(reason);
    if *fail_count >= settings.fail_threshold.max(1) {
        let n = *fail_count;
        let until = now + settings.fail_pause_minutes as i64 * 60_000;
        *fail_count = 0;
        *auto_paused_until = Some(until);
        log_line(
            &paths,
            "WARN",
            &format!(
                "登录失败：连续失败 {} 次，达到阈值 {}；自动暂停 {} 分钟，至 {}",
                n,
                settings.fail_threshold,
                settings.fail_pause_minutes,
                fmt_time_hm(until)
            ),
        );
        {
            let mut sh = lock_shared(shared);
            sh.state.status = AppStatus::Paused;
            sh.state.auto_paused_until_ms = Some(until);
            sh.state.detail = format!(
                "连续失败 {} 次，已自动暂停至 {}。请检查账号或网络后点“继续自动登录”。",
                n,
                fmt_time_hm(until)
            );
            sh.state.next_check_ms = None;
            sh.state.last_checked_ms = Some(now);
        }
        emit_balloon(
            shared,
            "STULink 自动登录已暂停",
            &format!(
                "连续登录失败 {} 次，已暂停 {} 分钟。请打开托盘面板查看原因并手动继续。",
                n, settings.fail_pause_minutes
            ),
        );
        notify_state();
        TickResult::Paused
    } else {
        let n = *fail_count;
        let delay = login_backoff_ms(n, settings.day_interval_secs);
        log_line(
            &paths,
            "WARN",
            &format!(
                "登录失败（连续第 {} 次）：{}；退避 {} 秒后重试（阈值 {} 次）",
                n,
                reason,
                delay / 1000,
                settings.fail_threshold
            ),
        );
        {
            let mut sh = lock_shared(shared);
            sh.state.status = AppStatus::Retrying;
            sh.state.detail = format!(
                "登录失败（连续第 {} 次）：{}；将在 {} 秒后重试。",
                n,
                reason,
                delay / 1000
            );
            sh.state.last_checked_ms = Some(now);
        }
        notify_state();
        TickResult::Next(delay)
    }
}

fn handle_too_frequent(
    shared: &SharedRef,
    settings: &Settings,
    cred_rev: u64,
    fail_count: &mut u32,
    transient_count: &mut u32,
    auto_paused_until: &mut Option<i64>,
    portal_msg: &str,
    now: i64,
    kind: &str,
) -> TickResult {
    if lock_shared(shared).cred_revision != cred_rev {
        return TickResult::Aborted;
    }
    let msg = safe_msg(portal_msg);
    let until = now + settings.fail_pause_minutes as i64 * 60_000;
    *fail_count = 0;
    *transient_count = 0;
    *auto_paused_until = Some(until);
    let paths = lock_shared(shared).paths.clone();
    log_line(
        &paths,
        "WARN",
        &format!(
            "门户提示操作频繁（{}）；暂停提交登录 {} 分钟，至 {}",
            msg,
            settings.fail_pause_minutes,
            fmt_time_hm(until)
        ),
    );
    {
        let mut sh = lock_shared(shared);
        if sh.cred_revision != cred_rev {
            return TickResult::Aborted;
        }
        sh.state.status = AppStatus::Paused;
        sh.state.auto_paused_until_ms = Some(until);
        sh.state.detail = format!(
            "门户提示操作频繁：{}。已自动暂停至 {}，不会继续提交登录。",
            msg,
            fmt_time_hm(until)
        );
        sh.state.next_check_ms = None;
        sh.state.last_checked_ms = Some(now);
        append_auth(&mut sh, kind, "操作频繁，暂停等待", &msg, now);
    }
    emit_balloon(
        shared,
        "STULink 正在等待",
        &format!(
            "门户提示操作频繁，已暂停登录 {} 分钟。",
            settings.fail_pause_minutes
        ),
    );
    notify_state();
    TickResult::Paused
}

fn handle_account_frozen(
    shared: &SharedRef,
    settings: &Settings,
    cred_rev: u64,
    fail_count: &mut u32,
    transient_count: &mut u32,
    auto_paused_until: &mut Option<i64>,
    portal_msg: &str,
    now: i64,
    kind: &str,
) -> TickResult {
    if lock_shared(shared).cred_revision != cred_rev {
        return TickResult::Aborted;
    }
    let msg = safe_msg(portal_msg);
    let pause_minutes = settings.fail_pause_minutes.max(30);
    let until = now + pause_minutes as i64 * 60_000;
    *fail_count = 0;
    *transient_count = 0;
    *auto_paused_until = Some(until);
    let paths = lock_shared(shared).paths.clone();
    log_line(
        &paths,
        "WARN",
        &format!(
            "账号受限：门户提示账号被冻结/锁定（{}）；立即停止自动提交，暂停 {} 分钟至 {}",
            msg,
            pause_minutes,
            fmt_time_hm(until)
        ),
    );
    {
        let mut sh = lock_shared(shared);
        if sh.cred_revision != cred_rev {
            return TickResult::Aborted;
        }
        sh.state.status = AppStatus::Paused;
        sh.state.auto_paused_until_ms = Some(until);
        sh.state.detail = format!(
            "门户提示账号被冻结或限制：{}。已停止自动重试并暂停至 {}；请等待解冻或联系学校网络服务中心，不要频繁重试。",
            msg,
            fmt_time_hm(until)
        );
        sh.state.next_check_ms = None;
        sh.state.last_checked_ms = Some(now);
        append_auth(&mut sh, kind, "账号被冻结，停止自动重试", &msg, now);
    }
    emit_balloon(
        shared,
        "STULink 已停止自动重试",
        "门户提示账号被冻结或限制，自动登录已停止。请等待解冻或联系学校网络服务中心。",
    );
    notify_state();
    TickResult::Paused
}

fn describe_quota(q: &QuotaInfo) -> String {
    let mut parts = Vec::new();
    parts.push(format!("套餐={}", q.plan.label()));
    parts.push(format!(
        "已用={}",
        q.used_bytes.map(fmt_bytes).unwrap_or_else(|| "未知".into())
    ));
    if q.plan == PlanKind::Unlimited {
        parts.push("总额度=不限量".into());
        parts.push("剩余=不限量".into());
    } else {
        parts.push(format!(
            "基础={}",
            q.base_bytes.map(fmt_bytes).unwrap_or_else(|| "未知".into())
        ));
        parts.push(format!(
            "加购={}",
            q.addon_bytes
                .map(fmt_bytes)
                .unwrap_or_else(|| "未知".into())
        ));
        parts.push(format!(
            "合计={}",
            q.total_bytes
                .map(fmt_bytes)
                .unwrap_or_else(|| "未知".into())
        ));
        parts.push(format!(
            "剩余={}",
            q.remaining()
                .map(fmt_bytes)
                .unwrap_or_else(|| "未知".into())
        ));
        if let Some(p) = q.percent() {
            parts.push(format!("已用占比={:.1}%", p));
        }
    }
    parts.push(format!("今日采样={}", q.samples_today));
    parts.join("；")
}

/// Decide which quota balloon (if any) a fresh portal reading warrants.
///
/// Pure function: the caller persists the alert ledger and suppresses a
/// candidate whose `kind` has already been sent today. Keeping the policy
/// separate makes the 80% / 95% / low-remaining boundaries directly testable.
fn alert_candidate(
    plan: PlanKind,
    used: Option<u64>,
    total: Option<u64>,
    percent: Option<f64>,
    remaining: Option<u64>,
    settings: &Settings,
) -> Option<(&'static str, &'static str, String)> {
    match plan {
        PlanKind::Zero => Some((
            "zero",
            "STULink 套餐提醒",
            "门户显示当前账号未订阅或套餐额度为 0。请确认账号套餐状态（本工具不提供充值或购买）。"
                .into(),
        )),
        PlanKind::Metered | PlanKind::Unlimited => {
            let (Some(used), Some(total), Some(pct), Some(remaining)) =
                (used, total, percent, remaining)
            else {
                return None;
            };
            let urgent_by_pct = pct >= settings.urgent_percent as f64;
            let urgent_by_remaining = settings.urgent_remaining_mb > 0
                && remaining < settings.urgent_remaining_mb as u64 * MIB;
            if urgent_by_pct || urgent_by_remaining {
                Some((
                    "urgent",
                    "STULink 额度紧急提醒",
                    format!(
                        "今日已用 {} / {}（{:.1}%），剩余 {}。已触发紧急额度提醒。",
                        fmt_bytes(used),
                        fmt_bytes(total),
                        pct,
                        fmt_bytes(remaining)
                    ),
                ))
            } else if settings.warn_percent > 0 && pct >= settings.warn_percent as f64 {
                Some((
                    "warn",
                    "STULink 流量提醒",
                    format!(
                        "今日已用 {} / {}（{:.0}%），达到 {}% 提醒线；剩余 {}。",
                        fmt_bytes(used),
                        fmt_bytes(total),
                        pct,
                        settings.warn_percent,
                        fmt_bytes(remaining)
                    ),
                ))
            } else {
                None
            }
        }
        PlanKind::Unknown => None,
    }
}

/// Apply a validated portal session's quota reading to state/history and decide
/// which (if any) one-per-day quota balloons to send. The caller has already
/// verified that the session is genuinely online.
fn process_quota(
    shared: &SharedRef,
    settings: &Settings,
    parsed: &crate::portal::ParsedFlux,
    cred_rev: u64,
    night: bool,
    now: i64,
) -> QuotaOutcome {
    let paths = lock_shared(shared).paths.clone();
    let (base_only, addons) = split_addons(&parsed.quota_text_original);
    let mut p2 = parsed.clone();
    p2.base_text = base_only;
    let today = day_key(now);
    let existing_samples = {
        let sh = lock_shared(shared);
        sh.state
            .history
            .daily
            .get(&today)
            .map(|r| r.samples)
            .unwrap_or(0)
    };
    let allow_record = !(night && !settings.night_record_usage);
    let samples = if allow_record {
        existing_samples.saturating_add(1)
    } else {
        existing_samples
    };
    let mut q = build_quota(&p2, &addons, samples, now);
    let valid = q.plan != PlanKind::Unknown
        && q.used_bytes.is_some()
        && (q.plan == PlanKind::Unlimited || q.total_bytes.is_some());

    if !valid {
        q.samples_today = existing_samples;
        let detail = if q.plan == PlanKind::Unknown {
            "套餐额度无法识别（门户页面结构可能已更新）；未写入统计，也未显示推测数值"
        } else {
            "当天已用流量无法识别；未写入统计，也未显示推测数值"
        };
        {
            let mut sh = lock_shared(shared);
            if sh.cred_revision != cred_rev {
                return QuotaOutcome::Stale;
            }
            sh.state.quota = Some(q.clone());
            if !parsed.username.trim().is_empty() {
                sh.state.username = parsed.username.clone();
            }
            sh.state.last_checked_ms = Some(now);
        }
        log_line(
            &paths,
            "WARN",
            &format!(
                "配额解析失败：{}；套餐原文长度={}字节；已用原文长度={}字节；加购项数={}（原文不写入日志）",
                detail,
                q.quota_text.len(),
                p2.used_text.len(),
                addons.len()
            ),
        );
        return QuotaOutcome::Unknown(format!("已在线，但{}", detail));
    }

    log_line(
        &paths,
        "INFO",
        &format!("加购识别：{}", safe_msg(&q.addon_note)),
    );
    log_line(
        &paths,
        "INFO",
        &format!(
            "门户账户：用户名={}；到期时间={}；账号状态={}",
            mask_account(&parsed.username),
            safe_msg(&parsed.expires),
            safe_msg(&parsed.account_status)
        ),
    );

    let mut balloons: Vec<(String, String)> = Vec::new();
    let mut history_saved = false;
    {
        let mut sh = lock_shared(shared);
        if sh.cred_revision != cred_rev {
            return QuotaOutcome::Stale;
        }
        sh.state.quota = Some(q.clone());
        if !parsed.username.trim().is_empty() {
            sh.state.username = parsed.username.clone();
        }
        sh.state.last_checked_ms = Some(now);
        let date_short = &today;
        if allow_record {
            let samples_now;
            {
                let rec = sh
                    .state
                    .history
                    .daily
                    .entry(today.clone())
                    .or_insert_with(|| DailyRecord {
                        date: today.clone(),
                        used_bytes: q.used_bytes.unwrap_or(0),
                        base_bytes: q.base_bytes,
                        addon_bytes: q.addon_bytes,
                        total_bytes: q.total_bytes,
                        plan_kind: q.plan,
                        quota_text: q.quota_text.clone(),
                        expires: q.expires.clone(),
                        account_status: q.account_status.clone(),
                        samples: 0,
                        first_seen_ms: now,
                        last_seen_ms: now,
                    });
                rec.used_bytes = q.used_bytes.unwrap_or(rec.used_bytes);
                rec.base_bytes = q.base_bytes;
                rec.addon_bytes = q.addon_bytes;
                rec.total_bytes = q.total_bytes;
                rec.plan_kind = q.plan;
                rec.quota_text = q.quota_text.clone();
                rec.expires = q.expires.clone();
                rec.account_status = q.account_status.clone();
                rec.samples = rec.samples.saturating_add(1);
                rec.last_seen_ms = now;
                samples_now = rec.samples;
            }
            // Retain a bit more than a year of daily readings for the weekly
            // and monthly views without allowing an unbounded local history.
            while sh.state.history.daily.len() > 400 {
                let Some(oldest) = sh.state.history.daily.keys().min().cloned() else {
                    break;
                };
                sh.state.history.daily.remove(&oldest);
            }
            // Keep quota's sample count in lockstep with the persisted record.
            if let Some(qs) = sh.state.quota.as_mut() {
                qs.samples_today = samples_now;
            }
        }

        let notify = settings.notify_enabled;
        let mut added_alert = false;
        let mut mark = |kind: &str, sh: &mut Shared| -> bool {
            if sh.state.history.has_alert(date_short, kind) {
                return false;
            }
            sh.state.history.alerts.push(crate::model::AlertEntry {
                day: date_short.clone(),
                kind: kind.to_string(),
                ts: now,
            });
            // Keep the alert ledger bounded; we only need recent days for
            // once-per-day deduplication.
            if sh.state.history.alerts.len() > 200 {
                let extra = sh.state.history.alerts.len() - 200;
                sh.state.history.alerts.drain(0..extra);
            }
            added_alert = true;
            true
        };
        if notify {
            if let Some((kind, title, body)) = alert_candidate(
                q.plan,
                q.used_bytes,
                q.total_bytes,
                q.percent(),
                q.remaining(),
                settings,
            ) {
                if mark(kind, &mut sh) {
                    balloons.push((title.into(), body));
                }
            }
        }
        if allow_record || added_alert {
            if let Err(e) = save_history(&sh.paths, &sh.state.history) {
                log_line(
                    &sh.paths,
                    "ERROR",
                    &format!("保存历史或告警去重状态失败：{}", e),
                );
            } else {
                history_saved = true;
            }
        }
    }
    log_line(
        &paths,
        "INFO",
        &format!(
            "用量记录：日期={}；{}；{}",
            today,
            describe_quota(&q),
            if allow_record {
                if history_saved {
                    "已写入历史"
                } else {
                    "本次仅在运行内存中更新，写入历史失败（见上方错误日志）"
                }
            } else {
                "夜间未记录用量（跳过写入历史与采样计数）"
            }
        ),
    );
    QuotaOutcome::Applied(balloons)
}

fn apply_success_state(shared: &SharedRef, cred_rev: u64, online_detail: &str) -> bool {
    let mut sh = lock_shared(shared);
    if sh.cred_revision != cred_rev {
        return false;
    }
    sh.state.status = AppStatus::Connected;
    sh.state.password_rejected = false;
    sh.state.campus_confirmed = true;
    sh.state.detail = online_detail.to_string();
    true
}

fn enter_not_campus(shared: &SharedRef, cred_rev: u64, detail: String, now: i64) {
    {
        let mut sh = lock_shared(shared);
        if sh.cred_revision == cred_rev {
            sh.state.status = AppStatus::NotCampus;
            sh.state.detail = detail;
            sh.state.campus_confirmed = false;
            sh.state.last_checked_ms = Some(now);
        }
    }
    notify_state();
}

fn perform_check(
    shared: &SharedRef,
    pending_morning: bool,
    fail_count: &mut u32,
    transient_count: &mut u32,
    auto_paused_until: &mut Option<i64>,
    last_login_attempt_ms: &mut Option<i64>,
    manual_override: bool,
    night: bool,
) -> TickResult {
    let now = now_ms();
    let paths = lock_shared(shared).paths.clone();
    let (settings, cred_rev, creds) = {
        let sh = lock_shared(shared);
        (
            sh.state.settings.clone(),
            sh.cred_revision,
            sh.credentials.clone(),
        )
    };
    if settings.paused {
        return TickResult::Aborted;
    }
    let Some(creds) = creds else {
        return TickResult::Aborted;
    };
    if creds.username.trim().is_empty() || creds.password.is_empty() {
        return TickResult::Aborted;
    }
    if settings.force_not_campus {
        log_line(
            &paths,
            "INFO",
            "校园网判定：用户在设置中强制按非校园网处理；不发起门户请求，不提交登录",
        );
        enter_not_campus(
            shared,
            cred_rev,
            "已手动设为非校园网：不探测门户、不提交登录。关闭“强制按非校园网处理”后才会恢复自动检测。".into(),
            now,
        );
        *transient_count = 0;
        return TickResult::NetworkPaused;
    }
    {
        let mut sh = lock_shared(shared);
        sh.state.status = AppStatus::Authenticating;
        sh.state.detail = if pending_morning {
            "夜间静默时段结束，正在主动重新认证并核验会话…".into()
        } else {
            "正在确认校园网环境与会话状态…".into()
        };
        sh.state.campus_confirmed = false;
        sh.state.last_checked_ms = Some(now);
    }
    log_line(
        &paths,
        "INFO",
        &format!(
            "巡检开始：夜间={}；计划间隔={} 秒；夜间允许登录={}；夜间记录用量={}；{}",
            night,
            settings.effective_interval_secs(night),
            settings.night_allow_login,
            settings.night_record_usage,
            if pending_morning {
                "晨间重新认证待执行"
            } else {
                "常规会话检查"
            }
        ),
    );
    notify_state();
    let client = match PortalClient::new(5000) {
        Ok(c) => c,
        Err(e) => {
            return handle_query_failure(
                shared,
                &settings,
                cred_rev,
                transient_count,
                &format!("无法初始化网络查询：{}", e),
                now,
            )
        }
    };

    // 1. Campus environment gate. Never submit credentials when not on campus.
    match probe_campus(&client) {
        Ok(CampusProbe::Confirmed) => {}
        Ok(CampusProbe::Rejected(reason)) => {
            log_line(
                &paths,
                "WARN",
                &format!(
                    "校园网判定：否（{}）；不提交登录，暂停自动检查",
                    safe_msg(&reason)
                ),
            );
            enter_not_campus(
                shared,
                cred_rev,
                format!(
                    "当前不在校园网：{}。已暂停定时检查，未提交登录；接入校园网（有线或 Wi-Fi）后会自动检测。",
                    safe_msg(&reason)
                ),
                now_ms(),
            );
            *transient_count = 0;
            log_line(&paths, "INFO", "校园网判定：否，自动暂停定时巡检；仅保留 Windows 网络接口变化监听，有线/Wi-Fi/热点切换时再检测");
            return TickResult::NetworkPaused;
        }
        Err(e) => {
            log_line(
                &paths,
                "INFO",
                &format!("校园网判定：否（无法访问门户：{}）", safe_msg(&e)),
            );
            {
                let mut sh = lock_shared(shared);
                if sh.cred_revision == cred_rev {
                    sh.state.status = AppStatus::NotCampus;
                    sh.state.detail = format!(
                        "当前不在校园网：无法访问校园网门户 1.1.1.2（{}）。已暂停定时检查，未提交登录；接入校园网（有线或 Wi-Fi）后会自动检测。",
                        safe_msg(&e)
                    );
                    sh.state.campus_confirmed = false;
                    sh.state.last_checked_ms = Some(now);
                }
            }
            *transient_count = 0;
            log_line(&paths, "INFO", "校园网判定：否，自动暂停定时巡检；仅保留 Windows 网络接口变化监听，有线/Wi-Fi/热点切换时再检测");
            notify_state();
            return TickResult::NetworkPaused;
        }
    }
    log_line(
        &paths,
        "INFO",
        "校园网判定：是（门户首页返回校园网认证页面）",
    );
    lock_shared(shared).state.campus_confirmed = true;
    if cred_rev != lock_shared(shared).cred_revision {
        return TickResult::Aborted;
    }

    let kind = if pending_morning {
        "夜间结束重新认证"
    } else {
        "登录"
    };
    let need_login = pending_morning;
    if pending_morning {
        log_line(
            &paths,
            "INFO",
            "夜间结束：主动重新认证一次，先请求注销旧会话以刷新门户状态",
        );
        let logout_result = submit_logout(&client);
        let (res_label, msg) = match &logout_result {
            Ok(m) => ("成功", m.clone()),
            Err(e) => ("未确认", e.clone()),
        };
        log_line(
            &paths,
            if logout_result.is_ok() {
                "INFO"
            } else {
                "WARN"
            },
            &format!(
                "注销旧会话：{}（{}）；继续执行重新登录",
                res_label,
                safe_msg(&msg)
            ),
        );
        {
            let mut sh = lock_shared(shared);
            if sh.cred_revision == cred_rev {
                append_auth(&mut sh, "夜间结束注销旧会话", res_label, &msg, now);
            }
        }
    }

    // 2. If not the planned morning re-auth, ask userflux whether the portal
    // session is genuinely alive. A reachable network is never treated as online.
    if !need_login {
        match fetch_flux_with_addons(&client) {
            FluxOutcome::Online(p) => {
                if !session_belongs_to_credentials(&creds.username, &p.username) {
                    log_line(
                        &paths,
                        "WARN",
                        &format!(
                            "在线判定：userflux 当前会话属于“{}”，与已保存学号“{}”不一致；不视为本人已在线，也不采用该账号的流量数据",
                            mask_account(&p.username),
                            mask_account(&creds.username)
                        ),
                    );
                } else {
                    log_line(
                        &paths,
                        "INFO",
                        "在线判定：userflux 返回了正常会话与流量表格，且用户名与已保存学号一致",
                    );
                    match process_quota(shared, &settings, &p, cred_rev, night, now_ms()) {
                        QuotaOutcome::Applied(balloons) => {
                            *fail_count = 0;
                            *transient_count = 0;
                            *auto_paused_until = None;
                            if !apply_success_state(
                                shared,
                                cred_rev,
                                "门户会话有效；流量数据已更新。",
                            ) {
                                return TickResult::Aborted;
                            }
                            for (title, body) in balloons {
                                emit_balloon(shared, &title, &body);
                            }
                            notify_state();
                            return TickResult::Next(
                                settings.effective_interval_secs(night) as i64 * 1000,
                            );
                        }
                        QuotaOutcome::Unknown(msg) => {
                            *fail_count = 0;
                            return handle_query_failure(
                                shared,
                                &settings,
                                cred_rev,
                                transient_count,
                                &msg,
                                now_ms(),
                            );
                        }
                        QuotaOutcome::Stale => return TickResult::Aborted,
                    }
                }
            }
            FluxOutcome::Offline(reason) => {
                log_line(&paths, "INFO", &format!("会话无效：{}", safe_msg(&reason)));
            }
            FluxOutcome::NotCampus(reason) => {
                log_line(
                    &paths,
                    "WARN",
                    &format!(
                        "校园网判定：否（{}）；不提交登录，暂停自动检查",
                        safe_msg(&reason)
                    ),
                );
                enter_not_campus(
                    shared,
                    cred_rev,
                    format!(
                        "当前不在校园网：{}。已暂停检查，未提交登录；接入校园网后会自动检测。",
                        safe_msg(&reason)
                    ),
                    now_ms(),
                );
                *transient_count = 0;
                return TickResult::NetworkPaused;
            }
            FluxOutcome::Error(e) => {
                return handle_query_failure(
                    shared,
                    &settings,
                    cred_rev,
                    transient_count,
                    &format!("流量/会话查询失败：{}", e),
                    now_ms(),
                );
            }
        }
    }

    // 3. Night policy: keep probes low-frequency, never auto re-login unless
    // the user explicitly enabled night logins.
    if night && !settings.night_allow_login && !pending_morning {
        log_line(
            &paths,
            "INFO",
            "夜间静默策略：会话未在线，但夜间不允许自动登录；不提交凭据，保留到白天恢复",
        );
        {
            let mut sh = lock_shared(shared);
            if sh.cred_revision == cred_rev {
                sh.state.status = AppStatus::NightOffline;
                sh.state.detail = "夜间静默时段：门户会话未在线，按当前设置不自动登录。夜间结束后将自动重新认证。".into();
                sh.state.last_checked_ms = Some(now_ms());
            }
        }
        *transient_count = 0;
        notify_state();
        return TickResult::Next(settings.night_interval_secs as i64 * 1000);
    }

    // Re-verify immediately before the credential submission. This catches a
    // network switch between the first probe and login (e.g. campus Wi-Fi ->
    // phone hotspot) and clears the proof in the client.
    match probe_campus(&client) {
        Ok(CampusProbe::Confirmed) => {}
        Ok(CampusProbe::Rejected(reason)) => {
            let reason = safe_msg(&reason);
            log_line(
                &paths,
                "WARN",
                &format!(
                    "凭据提交前复核：{}；已停止提交凭据",
                    reason
                ),
            );
            enter_not_campus(
                shared,
                cred_rev,
                format!(
                    "当前不在校园网：凭据提交前复核未通过（{}）。已停止提交登录，接入校园网后会自动检测。",
                    reason
                ),
                now_ms(),
            );
            *transient_count = 0;
            return TickResult::NetworkPaused;
        }
        Err(e) => {
            log_line(
                &paths,
                "WARN",
                &format!(
                    "凭据提交前复核：无法访问门户（{}）；已停止提交凭据",
                    safe_msg(&e)
                ),
            );
            enter_not_campus(
                shared,
                cred_rev,
                format!(
                    "当前不在校园网：凭据提交前无法访问门户（{}）。已暂停检查，未提交登录。",
                    safe_msg(&e)
                ),
                now_ms(),
            );
            *transient_count = 0;
            return TickResult::NetworkPaused;
        }
    }

    // Re-check user intent right before the credential submission.
    {
        let sh = lock_shared(shared);
        if sh.cred_revision != cred_rev || sh.state.settings.paused || sh.state.password_rejected {
            log_line(
                &paths,
                "INFO",
                "巡检中止：暂停、密码拒绝或账号变更发生在登录提交之前",
            );
            return TickResult::Aborted;
        }
    }

    // Reconnect surge protection: even if the link flaps and every login
    // "succeeds" briefly, never auto-submit credentials more than once per
    // interval. Network-change wakeups are also gated by the worker loop.
    let login_now = now_ms();
    if !manual_override && !pending_morning {
        if let Some(last) = *last_login_attempt_ms {
            let remaining = auto_login_cooldown_remaining_ms(Some(last), login_now);
            if remaining > 0 {
                let wait_ms = remaining.max(1000);
                let wait_secs = (wait_ms + 999) / 1000;
                log_line(
                    &paths,
                    "INFO",
                    &format!(
                        "重连保护：距上次自动登录提交不足 {} 分钟，暂不重登；约 {} 秒后再安排检查（网络变化不会跳过此冷却）",
                        MIN_AUTO_LOGIN_INTERVAL_MS / 60_000,
                        wait_secs
                    ),
                );
                {
                    let mut sh = lock_shared(shared);
                    if sh.cred_revision == cred_rev {
                        sh.state.status = AppStatus::Retrying;
                        sh.state.detail = format!(
                            "检测到会话未在线。为防止频繁认证触发门户冻结，已暂缓自动重连，约 {} 分钟后自动重试。",
                            (wait_secs + 59) / 60
                        );
                    }
                }
                notify_state();
                return TickResult::Next(wait_ms);
            }
        }
    }
    *last_login_attempt_ms = Some(login_now);

    // 4. Submit login and then *verify the session* through userflux again.
    {
        let mut sh = lock_shared(shared);
        sh.state.status = AppStatus::Authenticating;
        sh.state.detail = if night {
            "夜间允许登录：正在提交登录，随后向门户核验会话…".into()
        } else {
            "正在提交校园网登录，随后向门户核验会话…".into()
        };
    }
    log_line(
        &paths,
        "INFO",
        &format!(
            "登录提交：用户名={}；类型={}；密码不会写入日志（已由 DPAPI 保护的凭据在内存中使用）",
            mask_account(&creds.username), kind
        ),
    );
    notify_state();
    let login_result = submit_login(&client, creds.username.trim(), &creds.password);
    let login_outcome = match login_result {
        Ok(o) => o,
        Err(e) => {
            let msg = format!("登录请求失败：{}", safe_msg(&e));
            log_line(
                &paths,
                "WARN",
                &format!("登录结果：请求失败（{}）", safe_msg(&e)),
            );
            {
                let mut sh = lock_shared(shared);
                if sh.cred_revision == cred_rev {
                    append_auth(&mut sh, kind, "失败", &msg, now);
                }
            }
            return handle_login_failure(
                shared,
                &settings,
                cred_rev,
                fail_count,
                transient_count,
                auto_paused_until,
                &msg,
                now_ms(),
            );
        }
    };

    match login_outcome {
        LoginOutcome::PasswordRejected(msg) => {
            let r = handle_password_rejected(shared, cred_rev, &msg, now_ms(), kind);
            if matches!(r, TickResult::Aborted) {
                return r;
            }
            *fail_count = 0;
            *transient_count = 0;
            *auto_paused_until = None;
            r
        }
        LoginOutcome::AccountFrozen(msg) => {
            log_line(
                &paths,
                "WARN",
                &format!("登录结果：账号被门户冻结或限制（{}）；停止自动重试", safe_msg(&msg)),
            );
            handle_account_frozen(
                shared,
                &settings,
                cred_rev,
                fail_count,
                transient_count,
                auto_paused_until,
                &msg,
                now_ms(),
                kind,
            )
        }
        LoginOutcome::TooFrequent(msg) => {
            log_line(
                &paths,
                "WARN",
                &format!("登录结果：门户提示操作频繁（{}）", safe_msg(&msg)),
            );
            handle_too_frequent(
                shared,
                &settings,
                cred_rev,
                fail_count,
                transient_count,
                auto_paused_until,
                &msg,
                now_ms(),
                kind,
            )
        }
        LoginOutcome::NotCampus(msg) => {
            let m = safe_msg(&msg);
            log_line(
                &paths,
                "WARN",
                &format!("登录中止：{}；未确认校园网环境，不重试", m),
            );
            {
                let mut sh = lock_shared(shared);
                if sh.cred_revision == cred_rev {
                    append_auth(&mut sh, kind, "中止（非校园网）", &m, now_ms());
                }
            }
            enter_not_campus(
                shared,
                cred_rev,
                format!("当前不在校园网：{}。已暂停检查，不会自动重试。", m),
                now_ms(),
            );
            *transient_count = 0;
            return TickResult::NetworkPaused;
        }
        LoginOutcome::Failed(msg) => {
            let m = safe_msg(&msg);
            log_line(&paths, "WARN", &format!("登录结果：失败（{}）", m));
            {
                let mut sh = lock_shared(shared);
                if sh.cred_revision == cred_rev {
                    append_auth(&mut sh, kind, "失败", &m, now);
                }
            }
            handle_login_failure(
                shared,
                &settings,
                cred_rev,
                fail_count,
                transient_count,
                auto_paused_until,
                &m,
                now_ms(),
            )
        }
        LoginOutcome::Success(msg) | LoginOutcome::AlreadyOnline(msg) => {
            log_line(
                &paths,
                "INFO",
                &format!(
                    "登录接口返回：{}；正在向 userflux 再次确认会话…",
                    safe_msg(&msg)
                ),
            );
            // Abort further state changes if the user paused/changed credentials mid-request.
            {
                let sh = lock_shared(shared);
                if sh.cred_revision != cred_rev || sh.state.settings.paused {
                    log_line(&paths, "INFO", "登录响应已返回，但期间暂停/账号已变更；丢弃本次结果，待控制状态稳定后再核验");
                    return TickResult::Aborted;
                }
            }
            match fetch_flux_with_addons(&client) {
                FluxOutcome::Online(p) => {
                    if !session_belongs_to_credentials(&creds.username, &p.username) {
                        let m = format!(
                            "登录接口有返回，但 userflux 复核得到的门户账号“{}”与已保存学号“{}”不一致；未确认本人会话",
                            mask_account(&p.username),
                            mask_account(&creds.username)
                        );
                        log_line(&paths, "WARN", &format!("在线判定：未确认。{}", m));
                        {
                            let mut sh = lock_shared(shared);
                            if sh.cred_revision == cred_rev {
                                append_auth(&mut sh, kind, "未确认（账号不一致）", &m, now_ms());
                            }
                        }
                        return handle_login_failure(
                            shared,
                            &settings,
                            cred_rev,
                            fail_count,
                            transient_count,
                            auto_paused_until,
                            &m,
                            now_ms(),
                        );
                    }
                    log_line(
                        &paths,
                        "INFO",
                        "在线判定：登录接口返回成功后，userflux 复核确认会话已建立",
                    );
                    let verify_now = now_ms();
                    let auth_msg = format!(
                        "{}；userflux 会话复核通过（门户用户 {}，账号状态 {}）",
                        safe_msg(&msg),
                        mask_account(&p.username),
                        if p.account_status.trim().is_empty() {
                            "未提供".to_string()
                        } else {
                            safe_msg(&p.account_status)
                        }
                    );
                    let quota_outcome =
                        process_quota(shared, &settings, &p, cred_rev, night, verify_now);
                    match quota_outcome {
                        QuotaOutcome::Applied(balloons) => {
                            {
                                let mut sh = lock_shared(shared);
                                if sh.cred_revision == cred_rev {
                                    append_auth(&mut sh, kind, "成功", &auth_msg, verify_now);
                                }
                            }
                            *fail_count = 0;
                            *transient_count = 0;
                            *auto_paused_until = None;
                            if !apply_success_state(
                                shared,
                                cred_rev,
                                "登录成功，并已通过门户会话复核；流量数据已更新。",
                            ) {
                                return TickResult::Aborted;
                            }
                            for (title, body) in balloons {
                                emit_balloon(shared, &title, &body);
                            }
                            notify_state();
                            return TickResult::Next(
                                settings.effective_interval_secs(night) as i64 * 1000,
                            );
                        }
                        QuotaOutcome::Unknown(m) => {
                            {
                                let mut sh = lock_shared(shared);
                                if sh.cred_revision == cred_rev {
                                    append_auth(
                                        &mut sh,
                                        kind,
                                        "成功（流量未知）",
                                        &auth_msg,
                                        verify_now,
                                    );
                                }
                            }
                            *fail_count = 0;
                            return handle_query_failure(
                                shared,
                                &settings,
                                cred_rev,
                                transient_count,
                                &m,
                                verify_now,
                            );
                        }
                        QuotaOutcome::Stale => return TickResult::Aborted,
                    }
                }
                FluxOutcome::Offline(reason) => {
                    let m = format!(
                        "登录接口返回“{}”，但 userflux 复核未发现有效会话（{}）；不判定为在线",
                        safe_msg(&msg),
                        safe_msg(&reason)
                    );
                    log_line(&paths, "WARN", &format!("在线判定：未确认。{}", m));
                    {
                        let mut sh = lock_shared(shared);
                        if sh.cred_revision == cred_rev {
                            append_auth(&mut sh, kind, "未确认（会话无效）", &m, now_ms());
                        }
                    }
                    return handle_login_failure(
                        shared,
                        &settings,
                        cred_rev,
                        fail_count,
                        transient_count,
                        auto_paused_until,
                        &m,
                        now_ms(),
                    );
                }
                FluxOutcome::NotCampus(reason) => {
                    let m = format!(
                        "登录后的 userflux 复核被重定向到非校园网地址（{}）；不判定为在线",
                        safe_msg(&reason)
                    );
                    log_line(&paths, "WARN", &format!("在线判定：未确认。{}", m));
                    {
                        let mut sh = lock_shared(shared);
                        if sh.cred_revision == cred_rev {
                            append_auth(&mut sh, kind, "未确认（非校园网）", &m, now_ms());
                        }
                    }
                    enter_not_campus(
                        shared,
                        cred_rev,
                        format!("当前不在校园网：{}。已暂停检查。", safe_msg(&reason)),
                        now_ms(),
                    );
                    *transient_count = 0;
                    return TickResult::NetworkPaused;
                }
                FluxOutcome::Error(e) => {
                    let m = format!(
                        "登录接口返回“{}”，但 userflux 复核请求失败（{}）；未确认会话，不判定为在线",
                        safe_msg(&msg),
                        safe_msg(&e)
                    );
                    log_line(&paths, "WARN", &format!("在线判定：未确认。{}", m));
                    {
                        let mut sh = lock_shared(shared);
                        if sh.cred_revision == cred_rev {
                            append_auth(&mut sh, kind, "未确认（复核失败）", &m, now_ms());
                        }
                    }
                    return handle_login_failure(
                        shared,
                        &settings,
                        cred_rev,
                        fail_count,
                        transient_count,
                        auto_paused_until,
                        &m,
                        now_ms(),
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_increases_and_caps() {
        let mut prev = 0;
        for n in 1..=4 {
            let d = login_backoff_ms(n, 60);
            assert!(d > prev, "backoff should grow at {n}");
            prev = d;
        }
        assert_eq!(login_backoff_ms(1, 60), 120_000);
        assert_eq!(login_backoff_ms(4, 60), 16 * 60_000);
        assert!(login_backoff_ms(8, 60) <= 30 * 60_000);
        // A long configured interval must never be shortened by the 30m cap.
        assert!(login_backoff_ms(1, 3600) >= 3600_000);
    }

    #[test]
    fn automatic_login_has_a_30_minute_cooldown() {
        let t0 = 1_000_000;
        assert_eq!(auto_login_cooldown_remaining_ms(None, t0), 0);
        assert_eq!(
            auto_login_cooldown_remaining_ms(Some(t0), t0 + 60_000),
            29 * 60 * 1000
        );
        assert_eq!(
            auto_login_cooldown_remaining_ms(Some(t0), t0 + 30 * 60 * 1000),
            0
        );
        assert_eq!(
            auto_login_cooldown_remaining_ms(Some(t0), t0 + 90 * 60 * 1000),
            0
        );
        // A flap two seconds after a login must not permit an immediate relogin.
        assert!(auto_login_cooldown_remaining_ms(Some(t0), t0 + 2_000) > 29 * 60 * 1000);
    }

    #[test]
    fn interval_selection() {
        let s = Settings::default();
        assert_eq!(s.effective_interval_secs(false), 300);
        assert_eq!(s.effective_interval_secs(true), 900);
    }

    #[test]
    fn quota_alerts_respect_thresholds_and_remaining() {
        let s = Settings::default();
        let total = 100 * MIB;
        // Below the warning line: no alert.
        assert!(alert_candidate(
            PlanKind::Metered,
            Some(79 * MIB),
            Some(total),
            Some(79.0),
            Some(21 * MIB),
            &s
        )
        .is_none());
        // At 80%: warning, not urgent.
        let (kind, _, body) = alert_candidate(
            PlanKind::Metered,
            Some(80 * MIB),
            Some(total),
            Some(80.0),
            Some(20 * MIB),
            &s,
        )
        .unwrap();
        assert_eq!(kind, "warn");
        assert!(body.contains("80%"));
        // At 95%: urgent replaces warning.
        let (kind, _, _) = alert_candidate(
            PlanKind::Metered,
            Some(95 * MIB),
            Some(total),
            Some(95.0),
            Some(5 * MIB),
            &s,
        )
        .unwrap();
        assert_eq!(kind, "urgent");
        // Under 5 MB remaining is urgent even when the percentage is low.
        let (kind, _, _) = alert_candidate(
            PlanKind::Metered,
            Some(1 * MIB),
            Some(100 * MIB),
            Some(1.0),
            Some(4 * MIB),
            &s,
        )
        .unwrap();
        assert_eq!(kind, "urgent");
        // Exactly 5 MB left and low percentage: not urgent via remaining.
        assert!(alert_candidate(
            PlanKind::Metered,
            Some(1 * MIB),
            Some(100 * MIB),
            Some(1.0),
            Some(5 * MIB),
            &s
        )
        .is_none());
    }

    #[test]
    fn quota_alerts_can_be_disabled_and_handle_zero() {
        let mut s = Settings::default();
        s.warn_percent = 0;
        assert!(alert_candidate(
            PlanKind::Metered,
            Some(85 * MIB),
            Some(100 * MIB),
            Some(85.0),
            Some(15 * MIB),
            &s
        )
        .is_none());
        // Disabling warnings must not disable the urgent tier.
        let (kind, _, _) = alert_candidate(
            PlanKind::Metered,
            Some(96 * MIB),
            Some(100 * MIB),
            Some(96.0),
            Some(4 * MIB),
            &s,
        )
        .unwrap();
        assert_eq!(kind, "urgent");
        // Zero plan has its own explanatory alert.
        let (kind, _, body) =
            alert_candidate(PlanKind::Zero, Some(0), Some(0), Some(0.0), Some(0), &s).unwrap();
        assert_eq!(kind, "zero");
        assert!(body.contains("未订阅或套餐额度为 0"));
        // Unknown must never invent a threshold alert.
        assert!(alert_candidate(
            PlanKind::Unknown,
            Some(99 * MIB),
            Some(100 * MIB),
            Some(99.0),
            Some(1 * MIB),
            &s
        )
        .is_none());
        // Unlimited has no total/percentage and therefore no metered alert.
        assert!(
            alert_candidate(PlanKind::Unlimited, Some(99 * MIB), None, None, None, &s).is_none()
        );
    }
}
