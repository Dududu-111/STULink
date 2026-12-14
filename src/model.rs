use chrono::{Datelike, Local, NaiveDate, TimeZone};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const APP_NAME: &str = "STULink";
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const PORTAL_URL: &str = "http://1.1.1.2/";
pub const PORTAL_HOST: &str = "1.1.1.2";
pub const PORTAL_BASE: &str = "http://1.1.1.2";
pub const PORTAL_USER_AGENT: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";
pub const MIB: u64 = 1024 * 1024;
pub const GIB: u64 = 1024 * 1024 * 1024;
pub const DEFAULT_NIGHT_START: &str = "23:30";
pub const DEFAULT_NIGHT_END: &str = "06:33";

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn local_date(ms: i64) -> NaiveDate {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|d| d.date_naive())
        .unwrap_or_else(|| Local::now().date_naive())
}

pub fn day_key(ms: i64) -> String {
    local_date(ms).format("%Y-%m-%d").to_string()
}

pub fn fmt_time_hms(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|d| d.format("%H:%M:%S").to_string())
        .unwrap_or_else(|| "--:--:--".into())
}

pub fn fmt_datetime(ms: i64) -> String {
    Local
        .timestamp_millis_opt(ms)
        .single()
        .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|| "—".into())
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
#[serde(default)]
pub struct Settings {
    pub paused: bool,
    pub fail_threshold: u32,
    pub fail_pause_minutes: u32,
    pub day_interval_secs: u32,
    pub night_interval_secs: u32,
    pub night_start: String,
    pub night_end: String,
    pub night_allow_login: bool,
    pub night_record_usage: bool,
    pub morning_reauth: bool,
    pub warn_percent: u32,
    pub notify_enabled: bool,
    pub urgent_percent: u32,
    pub urgent_remaining_mb: u32,
    pub autostart: bool,
    /// Manual safety latch: treat the current network as off-campus and never
    /// probe the portal or submit credentials while enabled.
    pub force_not_campus: bool,
    #[serde(default)]
    pub welcome_shown: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            paused: false,
            fail_threshold: 5,
            fail_pause_minutes: 30,
            day_interval_secs: 300,
            night_interval_secs: 900,
            night_start: DEFAULT_NIGHT_START.into(),
            night_end: DEFAULT_NIGHT_END.into(),
            night_allow_login: false,
            night_record_usage: false,
            morning_reauth: true,
            warn_percent: 80,
            notify_enabled: true,
            urgent_percent: 95,
            urgent_remaining_mb: 5,
            autostart: false,
            force_not_campus: false,
            welcome_shown: false,
        }
    }
}

pub fn parse_hhmm(s: &str) -> Option<u32> {
    if s.len() != 5 || s.as_bytes()[2] != b':' {
        return None;
    }
    let h: u32 = s[0..2].parse().ok()?;
    let m: u32 = s[3..5].parse().ok()?;
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

impl Settings {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=20).contains(&self.fail_threshold) {
            return Err("连续失败阈值必须在 1–20 次之间".into());
        }
        if !(1..=1440).contains(&self.fail_pause_minutes) {
            return Err("失败后暂停时长必须在 1–1440 分钟之间".into());
        }
        if !(5..=3600).contains(&self.day_interval_secs) {
            return Err("白天采样间隔必须在 5–3600 秒之间".into());
        }
        if !(30..=7200).contains(&self.night_interval_secs) {
            return Err("夜间保活间隔必须在 30–7200 秒之间".into());
        }
        let ns = parse_hhmm(&self.night_start).ok_or("夜间开始时间格式应为 HH:MM，例如 23:30")?;
        let ne = parse_hhmm(&self.night_end).ok_or("夜间结束时间格式应为 HH:MM，例如 06:33")?;
        if ns == ne {
            return Err("夜间结束时间不能等于开始时间".into());
        }
        if self.warn_percent > 99 {
            return Err("普通告警百分比必须在 0–99 之间（0 表示关闭）".into());
        }
        if self.urgent_percent == 0 || self.urgent_percent > 100 {
            return Err("紧急告警百分比必须在 1–100 之间".into());
        }
        if self.warn_percent > 0 && self.urgent_percent <= self.warn_percent {
            return Err("紧急告警百分比应大于普通告警百分比".into());
        }
        if self.urgent_remaining_mb > 1_048_576 {
            return Err("紧急剩余流量阈值必须在 0–1048576 MB 之间（0 表示关闭该项）".into());
        }
        Ok(())
    }

    pub fn is_night(&self, minutes_of_day: u32) -> bool {
        let s = parse_hhmm(&self.night_start).unwrap_or(23 * 60 + 30);
        let e = parse_hhmm(&self.night_end)
            .unwrap_or_else(|| parse_hhmm(DEFAULT_NIGHT_END).unwrap_or(6 * 60 + 33));
        if s < e {
            minutes_of_day >= s && minutes_of_day < e
        } else {
            minutes_of_day >= s || minutes_of_day < e
        }
    }

    pub fn effective_interval_secs(&self, night: bool) -> u32 {
        if night {
            self.night_interval_secs
        } else {
            self.day_interval_secs
        }
    }

    pub fn diff_summary(&self, new: &Settings) -> String {
        let mut parts = Vec::new();
        macro_rules! d {
            ($field:ident, $label:expr) => {
                if self.$field != new.$field {
                    parts.push(format!("{}: {} → {}", $label, self.$field, new.$field));
                }
            };
        }
        d!(paused, "暂停");
        d!(fail_threshold, "失败阈值");
        d!(fail_pause_minutes, "失败后暂停(分)");
        d!(day_interval_secs, "白天间隔(秒)");
        d!(night_interval_secs, "夜间保活(秒)");
        d!(night_start, "夜间开始");
        d!(night_end, "夜间结束");
        d!(night_allow_login, "夜间允许登录");
        d!(night_record_usage, "夜间记录用量");
        d!(morning_reauth, "晨间重新认证");
        d!(warn_percent, "普通告警(%)");
        d!(notify_enabled, "桌面通知");
        d!(urgent_percent, "紧急告警(%)");
        d!(urgent_remaining_mb, "剩余不足(MB)");
        d!(autostart, "开机自启");
        d!(force_not_campus, "强制非校园网");
        if parts.is_empty() {
            "（无字段变化）".into()
        } else {
            parts.join("；")
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AppStatus {
    Starting,
    Connected,
    Authenticating,
    Retrying,
    Paused,
    NightOffline,
    NeedsAccount,
    PasswordRejected,
    Offline,
    NotCampus,
    QueryFailed,
}

impl AppStatus {
    pub fn label(self) -> &'static str {
        match self {
            AppStatus::Starting => "正在启动",
            AppStatus::Connected => "已连接",
            AppStatus::Authenticating => "认证中",
            AppStatus::Retrying => "重试中",
            AppStatus::Paused => "已暂停",
            AppStatus::NightOffline => "夜间未在线",
            AppStatus::NeedsAccount => "需要账号",
            AppStatus::PasswordRejected => "密码被门户拒绝",
            AppStatus::Offline => "当前不在线",
            AppStatus::NotCampus => "当前不在校园网",
            AppStatus::QueryFailed => "查询失败",
        }
    }

    pub fn is_online(self) -> bool {
        matches!(self, AppStatus::Connected)
    }

    pub fn is_paused_like(self) -> bool {
        matches!(self, AppStatus::Paused)
    }

    pub fn severity(self) -> Severity {
        match self {
            AppStatus::Connected => Severity::Good,
            AppStatus::Starting | AppStatus::Authenticating => Severity::Info,
            AppStatus::Retrying
            | AppStatus::NeedsAccount
            | AppStatus::NotCampus
            | AppStatus::NightOffline => Severity::Warn,
            AppStatus::Paused => Severity::Neutral,
            AppStatus::PasswordRejected | AppStatus::Offline | AppStatus::QueryFailed => {
                Severity::Bad
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Severity {
    Good,
    Info,
    Neutral,
    Warn,
    Bad,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum PlanKind {
    Metered,
    Unlimited,
    Zero,
    Unknown,
}

impl PlanKind {
    pub fn label(self) -> &'static str {
        match self {
            PlanKind::Metered => "按流量套餐",
            PlanKind::Unlimited => "不限量",
            PlanKind::Zero => "未订阅或额度为 0",
            PlanKind::Unknown => "未知",
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct QuotaInfo {
    pub date: String,
    pub plan: PlanKind,
    pub used_bytes: Option<u64>,
    pub base_bytes: Option<u64>,
    pub addon_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub quota_text: String,
    pub expires: String,
    pub account_status: String,
    pub updated_ms: i64,
    pub samples_today: u32,
    pub addon_note: String,
}

impl QuotaInfo {
    pub fn percent(&self) -> Option<f64> {
        match (self.used_bytes, self.total_bytes) {
            (Some(u), Some(t)) if t > 0 => Some((u as f64 / t as f64) * 100.0),
            _ => None,
        }
    }

    pub fn remaining(&self) -> Option<u64> {
        match (self.used_bytes, self.total_bytes) {
            (Some(u), Some(t)) => Some(t.saturating_sub(u)),
            _ => None,
        }
    }

    pub fn over_bytes(&self) -> u64 {
        match (self.used_bytes, self.total_bytes) {
            (Some(u), Some(t)) if u > t => u - t,
            _ => 0,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct DailyRecord {
    pub date: String,
    pub used_bytes: u64,
    pub base_bytes: Option<u64>,
    pub addon_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub plan_kind: PlanKind,
    pub quota_text: String,
    pub expires: String,
    pub account_status: String,
    pub samples: u32,
    pub first_seen_ms: i64,
    pub last_seen_ms: i64,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct AuthRecord {
    pub ts: i64,
    pub kind: String,
    pub result: String,
    pub message: String,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Debug)]
pub struct AlertEntry {
    pub day: String,
    pub kind: String,
    pub ts: i64,
}

#[derive(Clone, Serialize, Deserialize, Default, PartialEq, Debug)]
#[serde(default)]
pub struct HistoryData {
    pub daily: BTreeMap<String, DailyRecord>,
    pub auth: Vec<AuthRecord>,
    pub alerts: Vec<AlertEntry>,
}

impl HistoryData {
    pub fn has_alert(&self, day: &str, kind: &str) -> bool {
        self.alerts.iter().any(|a| a.day == day && a.kind == kind)
    }
    pub fn push_auth(&mut self, rec: AuthRecord) {
        self.auth.push(rec);
        if self.auth.len() > 80 {
            let extra = self.auth.len() - 80;
            self.auth.drain(0..extra);
        }
    }
    pub fn recent_auth(&self, n: usize) -> Vec<&AuthRecord> {
        self.auth.iter().rev().take(n).collect()
    }
    pub fn total_set(&self, date: &str) -> Option<u64> {
        self.daily.get(date).and_then(|r| r.total_bytes)
    }
}

#[derive(Clone, Debug)]
pub struct AppState {
    pub settings: Settings,
    pub status: AppStatus,
    pub detail: String,
    pub username: String,
    pub has_account: bool,
    pub password_rejected: bool,
    pub quota: Option<QuotaInfo>,
    pub next_check_ms: Option<i64>,
    pub auto_paused_until_ms: Option<i64>,
    pub night_active: bool,
    pub campus_confirmed: bool,
    pub last_checked_ms: Option<i64>,
    pub history: HistoryData,
    pub generation: u64,
    pub first_run: bool,
    pub data_dir_fallback: Option<String>,
}

impl AppState {
    pub fn new(
        settings: Settings,
        history: HistoryData,
        has_account: bool,
        username: String,
        first_run: bool,
    ) -> Self {
        let today = day_key(now_ms());
        let quota = history.daily.get(&today).map(|r| QuotaInfo {
            date: r.date.clone(),
            plan: r.plan_kind,
            used_bytes: Some(r.used_bytes),
            base_bytes: r.base_bytes,
            addon_bytes: r.addon_bytes,
            total_bytes: r.total_bytes,
            quota_text: r.quota_text.clone(),
            expires: r.expires.clone(),
            account_status: r.account_status.clone(),
            updated_ms: r.last_seen_ms,
            samples_today: r.samples,
            addon_note: String::new(),
        });
        Self {
            settings,
            status: AppStatus::Starting,
            detail: "正在启动后台巡检…".into(),
            username,
            has_account,
            password_rejected: false,
            quota,
            next_check_ms: None,
            auto_paused_until_ms: None,
            night_active: false,
            campus_confirmed: false,
            last_checked_ms: None,
            history,
            generation: 1,
            first_run,
            data_dir_fallback: None,
        }
    }
}

pub fn split_bytes(bytes: u64) -> (String, &'static str) {
    if bytes >= GIB {
        let v = bytes as f64 / GIB as f64;
        (format!("{:.2}", v), "GB")
    } else if bytes >= MIB {
        let v = bytes as f64 / MIB as f64;
        (format!("{:.1}", v), "MB")
    } else if bytes >= 1024 {
        let v = bytes as f64 / 1024.0;
        (format!("{:.0}", v), "KB")
    } else {
        (bytes.to_string(), "B")
    }
}

pub fn fmt_bytes(bytes: u64) -> String {
    let (n, u) = split_bytes(bytes);
    format!("{} {}", n, u)
}

pub fn week_dates(today: NaiveDate) -> Vec<NaiveDate> {
    let offset = today.weekday().num_days_from_monday() as i64;
    let monday = today - chrono::Duration::days(offset);
    (0..7).map(|i| monday + chrono::Duration::days(i)).collect()
}

pub fn month_dates(year: i32, month: u32) -> Vec<NaiveDate> {
    let first =
        NaiveDate::from_ymd_opt(year, month, 1).unwrap_or_else(|| Local::now().date_naive());
    let (ny, nm) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    let next_first =
        NaiveDate::from_ymd_opt(ny, nm, 1).unwrap_or(first + chrono::Duration::days(30));
    let count = (next_first - first).num_days().max(28) as u32;
    (0..count)
        .map(|i| first + chrono::Duration::days(i as i64))
        .collect()
}

pub fn weekday_cn(idx: usize) -> &'static str {
    ["一", "二", "三", "四", "五", "六", "日"][idx.min(6)]
}

pub fn selected_week_index(today: NaiveDate) -> usize {
    today.weekday().num_days_from_monday() as usize
}

pub fn selected_month_index(today: NaiveDate) -> usize {
    (today.day() - 1) as usize
}

pub fn avg_active(records: &[&DailyRecord]) -> Option<f64> {
    if records.is_empty() {
        None
    } else {
        Some(records.iter().map(|r| r.used_bytes as f64).sum::<f64>() / records.len() as f64)
    }
}

/// Parse a human portal value such as `4G`, `2.4338G`, `300MB`, `1.5 T`, `0`, `无限`.
/// Supports several decimal separators defensively. Returns bytes (binary units).
pub fn parse_portal_size(input: &str) -> Option<u64> {
    let s = input.trim().replace(',', "");
    if s.is_empty() {
        return None;
    }
    let lower = s.to_lowercase();
    if lower.contains("无限")
        || lower.contains("不限")
        || lower == "∞"
        || lower.contains("unlimited")
    {
        return None;
    }
    let mut num = String::new();
    let mut unit = String::new();
    for ch in lower.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            if unit.is_empty() {
                num.push(ch);
            }
        } else if !ch.is_whitespace() {
            unit.push(ch);
        }
    }
    // A decimal dot followed later by another digit-containing unit token is still the first number.
    let val: f64 = num.parse().ok()?;
    if !val.is_finite() || val < 0.0 {
        return None;
    }
    let mult: f64 = if unit.starts_with('t') {
        1024.0 * 1024.0 * 1024.0 * 1024.0
    } else if unit.starts_with('g') {
        1024.0 * 1024.0 * 1024.0
    } else if unit.starts_with('m') {
        1024.0 * 1024.0
    } else if unit.starts_with('k') {
        1024.0
    } else if unit.starts_with('b') || unit.is_empty() {
        1.0
    } else {
        return None;
    };
    let bytes = val * mult;
    if bytes > (u64::MAX as f64) || bytes < 0.0 {
        return None;
    }
    Some(bytes.round() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_defaults_validate() {
        let s = Settings::default();
        assert!(s.validate().is_ok());
        assert_eq!(s.night_start, "23:30");
        assert_eq!(s.night_end, "06:33");
        assert!(s.is_night(23 * 60 + 30));
        assert!(s.is_night(0));
        assert!(s.is_night(6 * 60 + 32));
        assert!(!s.is_night(6 * 60 + 33));
        assert!(!s.is_night(12 * 60));
    }

    #[test]
    fn settings_reject_bad_values() {
        let mut s = Settings::default();
        s.night_end = "23:30".into();
        assert!(s.validate().unwrap_err().contains("不能等于"));
        let mut s = Settings::default();
        s.warn_percent = 101;
        assert!(s.validate().is_err());
        let mut s = Settings::default();
        s.day_interval_secs = 0;
        assert!(s.validate().is_err());
        let mut s = Settings::default();
        s.urgent_percent = 70;
        assert!(s.validate().is_err());
    }

    #[test]
    fn same_day_window_works() {
        let mut s = Settings::default();
        s.night_start = "01:00".into();
        s.night_end = "05:00".into();
        assert!(s.validate().is_ok());
        assert!(s.is_night(60));
        assert!(!s.is_night(59));
        assert!(!s.is_night(300));
        assert!(s.is_night(299));
    }

    #[test]
    fn portal_sizes() {
        assert_eq!(parse_portal_size("4G"), Some(4 * GIB));
        assert_eq!(
            parse_portal_size("2.4338G").unwrap(),
            (2.4338f64 * GIB as f64).round() as u64
        );
        assert_eq!(parse_portal_size("0"), Some(0));
        assert_eq!(parse_portal_size("0M"), Some(0));
        assert_eq!(parse_portal_size("512MB"), Some(512 * MIB));
        assert_eq!(parse_portal_size("不限量"), None);
        assert_eq!(parse_portal_size("???"), None);
    }

    #[test]
    fn week_and_month() {
        let d = NaiveDate::from_ymd_opt(2026, 12, 14).unwrap(); // Monday
        let w = week_dates(d);
        assert_eq!(w.len(), 7);
        assert_eq!(w[0], d);
        assert_eq!(weekday_cn(6), "日");
        let m = month_dates(2026, 12);
        assert_eq!(m.len(), 31);
        assert_eq!(m[30].day(), 31);
        assert_eq!(month_dates(2024, 2).len(), 29);
    }
}
