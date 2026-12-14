use crate::model::{
    parse_portal_size, PlanKind, QuotaInfo, GIB, MIB, PORTAL_HOST, PORTAL_USER_AGENT,
};
use std::cell::Cell;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Networking::WinHttp::{
    WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest,
    WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData, WinHttpReceiveResponse,
    WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts, WINHTTP_ACCESS_TYPE_NO_PROXY,
    WINHTTP_ADDREQ_FLAG_ADD, WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_FLAG_REFRESH,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_NEVER,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
};

pub const REFERER_PC: &str = "http://1.1.1.2/ac_portal/default/pc.html?tabs=pwd";

#[cfg(debug_assertions)]
fn portal_endpoint() -> (String, u16) {
    // Debug builds only: lets interface tests point at a black hole without submitting
    // test credentials to the real campus portal. Release builds always use 1.1.1.2:80.
    let host = std::env::var("STULINK_TEST_PORTAL_HOST")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| PORTAL_HOST.to_string());
    let port = std::env::var("STULINK_TEST_PORTAL_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .unwrap_or(80);
    (host, port)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

type HINTERNET = *mut std::ffi::c_void;
struct Handle(HINTERNET);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

pub struct HttpOut {
    pub status: u16,
    pub body: String,
    /// Value of the `Location` response header, if any. Redirects are never
    /// followed automatically; callers must validate this target first.
    pub location: Option<String>,
}

pub fn decode_body(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(s) => s.to_string(),
        Err(_) => {
            let (cow, _, _) = encoding_rs::GB18030.decode(bytes);
            cow.into_owned()
        }
    }
}

/// A minimal synchronous WinHTTP client bound to the campus portal host.
pub struct PortalClient {
    session: Handle,
    connect: Handle,
    timeout_ms: i32,
    host: String,
    port: u16,
    /// Set only after `probe_campus` has positively identified the portal.
    /// `submit_login` refuses to transmit credentials without this proof.
    campus_verified: Cell<bool>,
}

impl PortalClient {
    pub fn new(timeout_ms: u32) -> Result<Self, String> {
        let ua = wide(PORTAL_USER_AGENT);
        let session_raw = unsafe {
            WinHttpOpen(
                ua.as_ptr(),
                WINHTTP_ACCESS_TYPE_NO_PROXY,
                std::ptr::null(),
                std::ptr::null(),
                0,
            )
        };
        if session_raw.is_null() {
            return Err(format!("无法初始化 WinHTTP（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        let session = Handle(session_raw);
        let t = timeout_ms.min(i32::MAX as u32) as i32;
        unsafe {
            WinHttpSetTimeouts(session.0, t, t, t, t);
        }
        #[cfg(debug_assertions)]
        let (host_str, port) = portal_endpoint();
        #[cfg(not(debug_assertions))]
        let (host_str, port) = (PORTAL_HOST.to_string(), 80u16);
        let host = wide(&host_str);
        let connect_raw = unsafe { WinHttpConnect(session.0, host.as_ptr(), port, 0) };
        if connect_raw.is_null() {
            return Err(format!("无法连接门户主机（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        Ok(Self {
            session,
            connect: Handle(connect_raw),
            timeout_ms: t,
            host: host_str,
            port,
            campus_verified: Cell::new(false),
        })
    }

    pub fn timeout_ms(&self) -> i32 {
        self.timeout_ms
    }

    fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        referer: Option<&str>,
    ) -> Result<HttpOut, String> {
        let verb = wide(method);
        let path_w = wide(path);
        let ref_w = referer.map(wide);
        let req_raw = unsafe {
            WinHttpOpenRequest(
                self.connect.0,
                verb.as_ptr(),
                path_w.as_ptr(),
                std::ptr::null(),
                ref_w
                    .as_ref()
                    .map(|v| v.as_ptr())
                    .unwrap_or(std::ptr::null()),
                std::ptr::null(),
                WINHTTP_FLAG_REFRESH,
            )
        };
        if req_raw.is_null() {
            return Err(format!("无法创建门户请求（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        let req = Handle(req_raw);
        // Do not let WinHTTP follow a Location automatically: a redirect from
        // the HTTP portal could otherwise carry the login form (including the
        // password) to a different host, or silently change the response source.
        let mut redirect_policy: u32 = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
        let policy_ok = unsafe {
            WinHttpSetOption(
                req.0,
                WINHTTP_OPTION_REDIRECT_POLICY,
                &mut redirect_policy as *mut u32 as *const c_void,
                std::mem::size_of::<u32>() as u32,
            )
        };
        if policy_ok == 0 {
            return Err(format!("无法启用门户请求的安全策略（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        let mut headers =
            String::from("Accept: */*\r\nContent-Type: application/x-www-form-urlencoded\r\n");
        if body.is_some() {
            headers.push_str("X-Requested-With: XMLHttpRequest\r\n");
        }
        let headers_w = wide(&headers);
        let add_ok = unsafe {
            WinHttpAddRequestHeaders(
                req.0,
                headers_w.as_ptr(),
                u32::MAX,
                WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
            )
        };
        if add_ok == 0 {
            return Err(format!("无法设置门户请求头（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        let body_bytes = body.map(|s| s.as_bytes()).unwrap_or(&[]);
        let send_ok = unsafe {
            WinHttpSendRequest(
                req.0,
                std::ptr::null(),
                0,
                if body.is_some() {
                    body_bytes.as_ptr() as *mut c_void
                } else {
                    std::ptr::null_mut()
                },
                body_bytes.len() as u32,
                body_bytes.len() as u32,
                0,
            )
        };
        if send_ok == 0 {
            return Err(format!("发送门户请求失败（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        let recv_ok = unsafe { WinHttpReceiveResponse(req.0, std::ptr::null_mut()) };
        if recv_ok == 0 {
            return Err(format!("读取门户响应失败（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        let mut status: u32 = 0;
        let mut len: u32 = std::mem::size_of::<u32>() as u32;
        let q_ok = unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                std::ptr::null(),
                &mut status as *mut u32 as *mut c_void,
                &mut len,
                std::ptr::null_mut(),
            )
        };
        if q_ok == 0 {
            return Err(format!("无法读取门户 HTTP 状态（错误 {}）", unsafe {
                GetLastError()
            }));
        }
        // Keep the redirect target as untrusted data. The probe below only
        // follows same-origin HTTP redirects within a small hop budget.
        let mut location_buf = [0u16; 2048];
        let mut location_len = (location_buf.len() * std::mem::size_of::<u16>()) as u32;
        let loc_ok = unsafe {
            WinHttpQueryHeaders(
                req.0,
                WINHTTP_QUERY_LOCATION,
                std::ptr::null(),
                location_buf.as_mut_ptr() as *mut c_void,
                &mut location_len,
                std::ptr::null_mut(),
            )
        };
        let location = if loc_ok != 0 {
            let end = location_buf
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(location_buf.len());
            Some(String::from_utf16_lossy(&location_buf[..end]))
        } else {
            None
        };
        let mut data: Vec<u8> = Vec::new();
        const LIMIT: usize = 512 * 1024;
        loop {
            let mut avail: u32 = 0;
            let ok = unsafe { WinHttpQueryDataAvailable(req.0, &mut avail) };
            if ok == 0 {
                return Err(format!("读取门户响应长度失败（错误 {}）", unsafe {
                    GetLastError()
                }));
            }
            if avail == 0 {
                break;
            }
            let want = (avail as usize).min(16 * 1024);
            let old_len = data.len();
            if old_len + want > LIMIT {
                return Err("门户响应超过 512 KiB 上限，已停止读取".into());
            }
            data.resize(old_len + want, 0);
            let mut got: u32 = 0;
            let ok = unsafe {
                WinHttpReadData(
                    req.0,
                    data[old_len..].as_mut_ptr() as *mut c_void,
                    want as u32,
                    &mut got,
                )
            };
            if ok == 0 {
                return Err(format!("读取门户响应内容失败（错误 {}）", unsafe {
                    GetLastError()
                }));
            }
            data.truncate(old_len + got as usize);
            if got == 0 {
                break;
            }
        }
        Ok(HttpOut {
            status: status as u16,
            body: decode_body(&data),
            location,
        })
    }
}

/// True when a page looks like the campus captive portal rather than some other
/// reachable address or a hotspot landing page.
pub fn looks_like_portal(html: &str) -> bool {
    let h = html.to_ascii_lowercase();
    let marker = h.contains("ac_portal")
        || h.contains("needauth")
        || h.contains("login.php")
        || (html.contains("上网认证")
            && (h.contains("password") || h.contains("密码") || h.contains("login")));
    marker && (html.contains("认证") || h.contains("ac_portal") || h.contains("login"))
}

/// Resolve a redirect `Location` only when it stays on the configured portal
/// origin over plain HTTP. Returns the request path (including any query).
///
/// This deliberately rejects HTTPS upgrades, scheme-relative URLs, userinfo,
/// other hosts/ports, backslashes and control characters. The real campus
/// gateway answers `GET /` with `302 Location: http://1.1.1.2:80/index.htm`;
/// public `1.1.1.2` (Cloudflare) instead redirects to an external HTTPS site.
pub fn same_origin_path(host: &str, port: u16, location: &str) -> Option<String> {
    let loc = location.trim();
    if loc.is_empty()
        || loc.len() > 2048
        || loc.chars().any(|c| c.is_control() || c.is_whitespace())
        || loc.contains('\\')
    {
        return None;
    }
    let raw_path = if loc.starts_with('/') {
        if loc.starts_with("//") {
            return None;
        }
        loc.to_string()
    } else if let Some(rest) = loc.strip_prefix("http://") {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let authority = &rest[..end];
        if authority.is_empty() || authority.contains('@') {
            return None;
        }
        let (loc_host, loc_port) = match authority.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().ok()?),
            None => (authority, 80),
        };
        if !loc_host.eq_ignore_ascii_case(host) || loc_port != port {
            return None;
        }
        let tail = &rest[end..];
        if tail.starts_with('?') || tail.starts_with('#') {
            format!("/{}", tail)
        } else if tail.is_empty() {
            "/".to_string()
        } else {
            tail.to_string()
        }
    } else {
        // Relative paths without a leading slash are not used by the real
        // portal and are rejected to keep this parser predictably narrow.
        return None;
    };
    let path = raw_path.split('#').next().unwrap_or("/");
    if path.starts_with('/') {
        Some(path.to_string())
    } else {
        None
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum CampusProbe {
    Confirmed,
    Rejected(String),
}

/// Ask the portal homepage whether this network is really the campus network.
/// Only a recognisable portal page on the configured HTTP origin counts.
/// Redirects are followed manually (same origin, bounded hops), never by
/// WinHTTP, and a redirect alone is not proof of a campus network.
pub fn probe_campus(client: &PortalClient) -> Result<CampusProbe, String> {
    client.campus_verified.set(false);
    const MAX_REDIRECT_HOPS: usize = 4;
    let mut path = "/".to_string();
    for hop in 0..=MAX_REDIRECT_HOPS {
        let out = client.request("GET", &path, None, None)?;
        if (200..300).contains(&out.status) {
            let verified = looks_like_portal(&out.body);
            client.campus_verified.set(verified);
            return Ok(if verified {
                CampusProbe::Confirmed
            } else {
                CampusProbe::Rejected(format!(
                    "门户首页返回 HTTP {}，但不是校园网认证页面",
                    out.status
                ))
            });
        }
        if (300..400).contains(&out.status) {
            if hop == MAX_REDIRECT_HOPS {
                return Ok(CampusProbe::Rejected(
                    "门户重定向次数过多，无法确认校园网环境".into(),
                ));
            }
            let Some(location) = out.location.as_deref() else {
                return Ok(CampusProbe::Rejected(format!(
                    "门户返回 HTTP {}，但缺少重定向地址",
                    out.status
                )));
            };
            let Some(next) = same_origin_path(&client.host, client.port, location) else {
                return Ok(CampusProbe::Rejected(format!(
                    "门户被重定向到非校园网地址（HTTP {}）",
                    out.status
                )));
            };
            path = next;
            continue;
        }
        if out.status >= 500 {
            return Err(format!("门户首页返回 HTTP {}", out.status));
        }
        // 4xx and anything unexpected is never enough to submit credentials.
        return Ok(CampusProbe::Rejected(format!(
            "门户首页返回 HTTP {}，无法确认校园网环境",
            out.status
        )));
    }
    Ok(CampusProbe::Rejected(
        "无法确认校园网环境（重定向未结束）".into(),
    ))
}

/// Whether a redirect response from the portal targets the same trusted
/// origin. Used to distinguish a normal expired campus session (same-origin
/// login redirect) from a public-network redirect (e.g. Cloudflare).
fn same_origin_redirect(client: &PortalClient, out: &HttpOut) -> bool {
    out.location
        .as_deref()
        .and_then(|loc| same_origin_path(&client.host, client.port, loc))
        .is_some()
}

#[derive(Debug, Clone)]
pub struct ParsedFlux {
    pub username: String,
    pub base_text: String,
    pub used_text: String,
    pub expires: String,
    pub account_status: String,
    pub quota_text_original: String,
}

pub enum FluxOutcome {
    Online(ParsedFlux),
    Offline(String),
    Error(String),
    /// The response proves this is not the campus portal (for example a
    /// redirect to a public site). Never auto-login in this state.
    NotCampus(String),
}

pub fn strip_non_content(html: &str) -> String {
    // Single-pass, case-insensitive removal of script/style/noscript blocks.
    // The old implementation lowercased and copied the whole remaining string
    // for every block, which was quadratic on hostile or repetitive HTML.
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut out = String::with_capacity(html.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'<' {
            let mut removed: Option<usize> = None;
            for tag in ["script", "style", "noscript"] {
                let open = format!("<{}", tag);
                if lower[i..].starts_with(&open) {
                    let after = i + open.len();
                    let boundary = lower.as_bytes().get(after).copied();
                    if boundary
                        .map_or(false, |b| b.is_ascii_whitespace() || b == b'>' || b == b'/')
                    {
                        let close = format!("</{}", tag);
                        let end = lower[after..]
                            .find(&close)
                            .and_then(|rel| {
                                lower[after + rel..]
                                    .find('>')
                                    .map(|gt| after + rel + gt + 1)
                            })
                            .unwrap_or(bytes.len());
                        removed = Some(end);
                        break;
                    }
                }
            }
            if let Some(end) = removed {
                out.push(' ');
                i = end;
                continue;
            }
        }
        let ch = html[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn decode_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < s.len() {
        if bytes[i] == b'&' {
            // Only named/numeric entities up to 10 bytes are meaningful here.
            // Looking at a bounded window keeps malformed input linear-time.
            let mut semi_rel = None;
            for (off, ch) in s[i + 1..].char_indices().take(11) {
                if ch == ';' && off + 1 <= 10 {
                    semi_rel = Some(off + 1);
                    break;
                }
            }
            if let Some(semi_rel) = semi_rel {
                    let ent = &s[i + 1..i + semi_rel];
                    let replacement: Option<String> = match ent.to_ascii_lowercase().as_str() {
                        "nbsp" => Some(" ".into()),
                        "amp" => Some("&".into()),
                        "lt" => Some("<".into()),
                        "gt" => Some(">".into()),
                        "quot" => Some("\"".into()),
                        "apos" | "#39" => Some("'".into()),
                        _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                            u32::from_str_radix(&ent[2..], 16)
                                .ok()
                                .and_then(char::from_u32)
                                .map(|c| c.to_string())
                        }
                        _ if ent.starts_with('#') => ent[1..]
                            .parse::<u32>()
                            .ok()
                            .and_then(char::from_u32)
                            .map(|c| c.to_string()),
                        _ => None,
                    };
                    if let Some(r) = replacement {
                        out.push_str(&r);
                        i += semi_rel + 1;
                        continue;
                    }
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Convert the portal table HTML into line-oriented text while retaining
/// attribute-hidden labels (some portals render key and value in adjacent
/// table cells, so every tag becomes a separator).
pub fn html_to_text(html: &str) -> String {
    let s = strip_non_content(html);
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => {
                in_tag = true;
                out.push('\n');
            }
            '>' => {
                in_tag = false;
                out.push('\n');
            }
            _ if in_tag => {}
            '\r' => {}
            _ => out.push(ch),
        }
    }
    let decoded = decode_entities(&out);
    let mut lines: Vec<String> = Vec::new();
    for line in decoded.lines() {
        let t = line.split_whitespace().collect::<Vec<_>>().join(" ");
        let t = t.trim().to_string();
        if !t.is_empty() {
            lines.push(t);
        }
    }
    lines.join("\n")
}

pub const FIELD_USER: &[&str] = &["用户名称", "用户名", "登录名"];
pub const FIELD_BASE: &[&str] = &[
    "日流量额",
    "套餐流量",
    "基础流量",
    "套餐额度",
    "月流量额",
    "日限额",
    "流量限额",
    "基础套餐流量",
    "产品流量",
    "套餐总量",
    "账户流量额",
];
pub const FIELD_USED: &[&str] = &[
    "当天流量",
    "今日流量",
    "当天已用流量",
    "今日已用流量",
    "当天已用",
    "今日已用",
    "已用流量",
];
pub const FIELD_EXPIRES: &[&str] = &[
    "过期时间",
    "到期时间",
    "账号到期时间",
    "帐号到期时间",
    "有效期至",
];
pub const FIELD_ACCOUNT: &[&str] = &["帐号状态", "账号状态", "用户状态"];
pub const FIELD_ADDON: &[&str] = &[
    "加购流量",
    "加购额度",
    "赠送流量",
    "赠送额度",
    "加赠流量",
    "加赠额度",
    "当日加购",
    "当天加购",
    "当日赠送",
    "当天赠送",
    "当天加赠",
    "当日加赠",
    "新增加购流量",
    "新增赠送流量",
];

fn all_known_keys() -> Vec<&'static str> {
    let mut v = Vec::new();
    for list in [
        FIELD_USER,
        FIELD_BASE,
        FIELD_USED,
        FIELD_EXPIRES,
        FIELD_ACCOUNT,
        FIELD_ADDON,
    ] {
        v.extend_from_slice(list);
    }
    v.sort_by_key(|k| std::cmp::Reverse(k.chars().count()));
    v.dedup();
    v
}

fn find_key_from(text: &str, keys: &[&str], from: usize) -> Option<(usize, usize)> {
    let mut best: Option<(usize, usize)> = None;
    for &k in keys {
        if let Some(rel) = text[from..].find(k) {
            let idx = from + rel;
            let better = match best {
                None => true,
                Some((bi, blen)) => idx < bi || (idx == bi && k.len() > blen),
            };
            if better {
                best = Some((idx, k.len()));
            }
        }
    }
    best
}

/// After a label, allow an optional list index (`加购流量1：`) and colon, or
/// just whitespace, before the value begins.
fn skip_label_tail(s: &str) -> usize {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && (b[i] == b' ' || b[i] == b'\t') {
        i += 1;
    }
    // Optional list index: 1-2 digits immediately before a colon.
    let mut j = i;
    while j < b.len() && b[j].is_ascii_digit() && j - i < 2 {
        j += 1;
    }
    if j > i {
        let mut k = j;
        while k < b.len() && (b[k] == b' ' || b[k] == b'\t') {
            k += 1;
        }
        let colon_len = if b.get(k) == Some(&b':') {
            1
        } else if s[k..].starts_with('：') {
            '：'.len_utf8()
        } else {
            0
        };
        if colon_len > 0 {
            return k + colon_len;
        }
    }
    if b.get(i) == Some(&b':') {
        return i + 1;
    }
    if s[i..].starts_with('：') {
        return i + '：'.len_utf8();
    }
    i
}

fn value_after(text: &str, key_start: usize, key_len: usize) -> String {
    let after_key = &text[key_start + key_len..];
    let skip = skip_label_tail(after_key);
    let rest = &after_key[skip..];
    let known = all_known_keys();
    let mut end = rest.find('\n').unwrap_or(rest.len());
    for k in &known {
        if let Some(pos) = rest[..end].find(k) {
            end = end.min(pos);
        }
    }
    let inline = rest[..end].trim();
    if !inline.is_empty() {
        return inline.to_string();
    }
    // Value lives in following cell/line(s).
    let mut out = Vec::new();
    for line in rest[end..].lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if known.iter().any(|k| t.starts_with(k)) {
            break;
        }
        out.push(t);
        if out.len() >= 2 {
            break;
        }
        break;
    }
    out.join(" ").trim().to_string()
}

pub fn extract_field(text: &str, keys: &[&str]) -> Option<String> {
    let (idx, key_len) = find_key_from(text, keys, 0)?;
    let val = value_after(text, idx, key_len);
    if val.is_empty() {
        None
    } else {
        Some(val)
    }
}

pub fn extract_all_fields(text: &str, keys: &[&str]) -> Vec<String> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some((idx, key_len)) = find_key_from(text, keys, from) {
        let val = value_after(text, idx, key_len);
        if !val.is_empty() {
            out.push(val);
        }
        from = idx + key_len;
        if from >= text.len() {
            break;
        }
    }
    out
}

fn is_unlimited_text(s: &str) -> bool {
    let l = s.to_ascii_lowercase();
    s.contains("无限") || s.contains("不限") || s.contains('∞') || l.contains("unlimited")
}

/// Sum every size-looking token in a value such as `1G+512MB` or `2G，1G`.
pub fn sum_portal_sizes(s: &str) -> Option<u64> {
    if is_unlimited_text(s) {
        return None;
    }
    let chars: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut total: u64 = 0;
    let mut found = false;
    while i < chars.len() {
        if chars[i].is_ascii_digit() {
            let start = i;
            let mut num = String::new();
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                num.push(chars[i]);
                i += 1;
            }
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            let unit_start = i;
            while i < chars.len()
                && (chars[i].is_ascii_alphabetic()
                    || chars[i] == 'Ｋ'
                    || chars[i] == 'Ｍ'
                    || chars[i] == 'Ｇ')
            {
                i += 1;
            }
            let unit: String = chars[unit_start..i]
                .iter()
                .collect::<String>()
                .to_ascii_lowercase();
            if unit.is_empty() && num.contains('.') {
                // A stray decimal is not a size.
                let _ = start;
                continue;
            }
            let mult: f64 = if unit.starts_with('t') {
                1024.0 * 1024.0 * 1024.0 * 1024.0
            } else if unit.starts_with('g') {
                GIB as f64
            } else if unit.starts_with('m') {
                MIB as f64
            } else if unit.starts_with('k') {
                1024.0
            } else if unit.starts_with('b') || unit.is_empty() {
                // A bare number inside a quota field is ambiguous; require a unit
                // except for an exact zero.
                if unit.is_empty() && num != "0" {
                    continue;
                }
                1.0
            } else {
                continue;
            };
            if let Ok(val) = num.parse::<f64>() {
                if val.is_finite() && val >= 0.0 {
                    total = total.saturating_add((val * mult).round() as u64);
                    found = true;
                }
            }
        } else {
            i += 1;
        }
    }
    if found {
        Some(total)
    } else {
        None
    }
}

/// Extract add-on/donation sizes mentioned inside the base quota text. The
/// returned text fragments plus the summed bytes are used to distinguish
/// inclusive (`含`) from additive (`+`) presentations.
fn embedded_addon_sizes(s: &str) -> Vec<u64> {
    let mut result = Vec::new();
    let kw = ["加购", "赠送", "加赠"];
    for k in kw {
        let mut from = 0;
        while let Some(rel) = s[from..].find(k) {
            let idx = from + rel + k.len();
            let after = &s[idx..];
            // Take up to the next add-on keyword or a closing bracket or plus.
            let mut stop = after.len();
            for other in kw {
                if let Some(p) = after.find(other) {
                    stop = stop.min(p);
                }
            }
            for delim in ['）', ')', ']', ']', '，', '。'] {
                if let Some(p) = after.find(delim) {
                    stop = stop.min(p);
                }
            }
            let seg = &after[..stop];
            if let Some(size) = sum_portal_sizes(seg) {
                result.push(size);
            }
            from = idx;
        }
    }
    result
}

#[derive(Debug, Clone)]
pub struct QuotaBreakdown {
    pub plan: PlanKind,
    pub used_bytes: Option<u64>,
    pub base_bytes: Option<u64>,
    pub addon_bytes: Option<u64>,
    pub total_bytes: Option<u64>,
    pub quota_text: String,
    pub addon_note: String,
}

/// Parse base quota text and optional standalone add-on field values according
/// to the two documented shapes:
///   base + standalone addon fields (sum them), or base text containing
///   `4G+加购2G` (add) / `4G（含加购2G）` (inclusive, base = total - addon).
pub fn parse_quota(
    base_text: &str,
    used_text: &str,
    standalone_addons: &[String],
) -> QuotaBreakdown {
    let base_trim = base_text.trim();
    let used_bytes = if used_text.trim().is_empty() || is_unlimited_text(used_text) {
        None
    } else {
        parse_portal_size(used_text)
    };
    let mut notes: Vec<String> = Vec::new();
    if base_trim.is_empty() {
        return QuotaBreakdown {
            plan: PlanKind::Unknown,
            used_bytes,
            base_bytes: None,
            addon_bytes: None,
            total_bytes: None,
            quota_text: String::new(),
            addon_note: "未找到套餐额度字段".into(),
        };
    }
    if is_unlimited_text(base_trim) {
        let standalone_sum: Option<u64> = if standalone_addons.is_empty() {
            None
        } else {
            Some(
                standalone_addons
                    .iter()
                    .filter_map(|x| sum_portal_sizes(x))
                    .fold(0u64, |acc, v| acc.saturating_add(v)),
            )
        };
        notes.push("套餐为不限量，剩余无上限；加购/赠送仅作记录".into());
        return QuotaBreakdown {
            plan: PlanKind::Unlimited,
            used_bytes,
            base_bytes: None,
            addon_bytes: standalone_sum,
            total_bytes: None,
            quota_text: base_trim.to_string(),
            addon_note: notes.join("；"),
        };
    }
    let standalone_sum: Option<u64> = if standalone_addons.is_empty() {
        None
    } else {
        let mut msgs = Vec::new();
        let mut sum = 0u64;
        for a in standalone_addons {
            match sum_portal_sizes(a) {
                Some(v) => {
                    sum = sum.saturating_add(v);
                    msgs.push(a.clone());
                }
                None => msgs.push(format!("无法识别({})", a)),
            }
        }
        notes.push(format!(
            "独立字段加购/赠送 {} 项：{}",
            standalone_addons.len(),
            msgs.join(" + ")
        ));
        if msgs.iter().all(|m| m.starts_with("无法识别")) {
            None
        } else {
            Some(sum)
        }
    };
    let explicit_zero = base_trim.contains("未订阅")
        || base_trim.contains("未开通")
        || base_trim.contains("未订购")
        || base_trim.contains("无套餐");
    let stated_size = if explicit_zero {
        Some(0)
    } else {
        parse_portal_size(base_trim)
    };
    let embedded = embedded_addon_sizes(base_trim);
    let embedded_sum: Option<u64> = if embedded.is_empty() {
        None
    } else {
        Some(
            embedded
                .iter()
                .copied()
                .fold(0u64, |acc, v| acc.saturating_add(v)),
        )
    };
    let Some(stated) = stated_size else {
        // Maybe the base text contains only an add-on (e.g. "加购2G"). Do not
        // invent a base plan, but report what is known.
        let addon = standalone_sum.or(embedded_sum);
        return QuotaBreakdown {
            plan: PlanKind::Unknown,
            used_bytes,
            base_bytes: None,
            addon_bytes: addon,
            total_bytes: addon,
            quota_text: base_trim.to_string(),
            addon_note: format!("{}；套餐额度无法识别，保留已识别数值", notes.join("；")),
        };
    };
    let is_inclusive = base_trim.contains('含');
    let mut addon = 0u64;
    let mut base = stated;
    let mut total = stated;
    if let Some(emb) = embedded_sum {
        addon = emb;
        if is_inclusive {
            base = stated.saturating_sub(emb);
            total = stated;
            notes.push(format!(
                "额度文本内嵌加购（含）：{} 为合计，基础 {} + 加购 {}",
                base_trim, base, emb
            ));
        } else {
            base = stated;
            total = stated.saturating_add(emb);
            notes.push(format!(
                "额度文本内嵌加购（另加）：基础 {} + 加购 {} = {}",
                base_trim, emb, total
            ));
        }
        if standalone_sum.is_some() {
            notes.push(
                "同时存在独立加购字段；为避免与内嵌加购重复计算，本次以额度文本内嵌数据为准".into(),
            );
        }
    } else if let Some(sa) = standalone_sum {
        addon = sa;
        total = stated.saturating_add(sa);
        notes.push(format!(
            "基础 {} + 独立字段加购 {} = {}",
            base_trim, sa, total
        ));
    } else if !standalone_addons.is_empty() {
        notes.push("存在独立加购字段但无法识别其数值；未计入合计".into());
    }
    let plan = if total == 0 && base == 0 {
        PlanKind::Zero
    } else {
        PlanKind::Metered
    };
    if standalone_addons.is_empty() && embedded_sum.is_none() {
        notes.push("门户未显示当日加购/赠送流量".into());
    }
    QuotaBreakdown {
        plan,
        used_bytes,
        base_bytes: Some(base),
        addon_bytes: Some(addon),
        total_bytes: Some(total),
        quota_text: base_trim.to_string(),
        addon_note: notes.join("；"),
    }
}

pub fn looks_like_flux_table(text: &str) -> bool {
    text.contains("用户名称") || (text.contains("日流量额") && text.contains("当天流量"))
}

/// After a manual logout or portal-side expiry, userflux does not always
/// answer with HTTP 401/403. Captive portals commonly send an empty body, a
/// redirect, or the login page with a human-readable "not logged in" notice.
/// Recognise all of those as an invalid session so the engine re-authenticates
/// instead of treating them as a traffic-parser failure and backing off.
fn flux_offline_hint(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Some("门户未返回有效会话（可能已注销或会话过期）".into());
    }
    let plain: String = trimmed.chars().take(160).collect();
    // The real portal answers a logged-out userflux POST with HTTP 200 and a
    // short GBK-encoded error table such as
    //   <table><tr><td>错误信息：网络异常，请重试！</td></tr></table>
    // It contains none of the usual "未登录" markers. It is still not a valid
    // session, so let the engine attempt a fresh login instead of treating it
    // as a traffic-parser failure and backing off without authenticating.
    if trimmed.contains("错误信息") || trimmed.contains("网络异常") {
        return Some(format!("门户返回错误提示：{}", plain.trim()));
    }
    let lower = trimmed.to_ascii_lowercase();
    let markers = [
        "未登录",
        "不能查看",
        "请登录",
        "请先登录",
        "重新登录",
        "请重新认证",
        "会话失效",
        "会话已失效",
        "会话过期",
        "会话已过期",
        "登录已过期",
        "未认证",
        "not login",
        "not logged",
        "login required",
        "login_required",
        "session expired",
        "session invalid",
        "unauthorized",
    ];
    if markers
        .iter()
        .any(|marker| trimmed.contains(marker) || lower.contains(marker))
    {
        return Some(format!("门户提示：{}", plain.trim()));
    }
    None
}

pub fn parse_flux_text(text: &str) -> FluxOutcome {
    let user = extract_field(text, FIELD_USER);
    let base = extract_field(text, FIELD_BASE);
    let used = extract_field(text, FIELD_USED);
    let expires = extract_field(text, FIELD_EXPIRES).unwrap_or_default();
    let account = extract_field(text, FIELD_ACCOUNT).unwrap_or_default();
    if user.is_none() && base.is_none() && used.is_none() {
        if let Some(reason) = flux_offline_hint(text) {
            return FluxOutcome::Offline(reason);
        }
        return FluxOutcome::Error(
            "门户返回页面中未找到流量/账号字段（页面结构可能已更新）".into(),
        );
    }
    let Some(base_text) = base else {
        return FluxOutcome::Error("门户返回了用户信息，但缺少套餐额度字段".into());
    };
    let used_text = used.unwrap_or_default();
    FluxOutcome::Online(ParsedFlux {
        username: user.unwrap_or_default(),
        quota_text_original: base_text.clone(),
        base_text,
        used_text,
        expires,
        account_status: account,
    })
}

pub fn fetch_flux(client: &PortalClient) -> FluxOutcome {
    match client.request("POST", "/ac_portal/userflux", Some(""), Some(REFERER_PC)) {
        Ok(out) => {
            if (300..400).contains(&out.status) {
                if !same_origin_redirect(client, &out) {
                    return FluxOutcome::NotCampus(format!(
                        "门户会话查询被重定向到非校园网地址（HTTP {}）",
                        out.status
                    ));
                }
                return FluxOutcome::Offline(format!(
                    "门户会话无效（HTTP {}，可能已注销或会话过期）",
                    out.status
                ));
            }
            if matches!(out.status, 401 | 403 | 404) {
                return FluxOutcome::Offline(format!(
                    "门户会话无效（HTTP {}，可能已注销或会话过期）",
                    out.status
                ));
            }
            if out.status >= 400 {
                return FluxOutcome::Error(format!("流量查询返回 HTTP {}", out.status));
            }
            if out.body.trim().is_empty() {
                return FluxOutcome::Offline(
                    "门户未返回有效会话（HTTP 200，响应为空；可能已注销或会话过期）".into(),
                );
            }
            let text = html_to_text(&out.body);
            let outcome = parse_flux_text(&text);
            if matches!(&outcome, FluxOutcome::Error(_)) && looks_like_portal(&out.body) {
                return FluxOutcome::Offline(
                    "门户返回认证页面而非会话数据（可能已注销或会话过期）".into(),
                );
            }
            outcome
        }
        Err(e) => FluxOutcome::Error(e),
    }
}

pub fn quota_from_parsed(p: &ParsedFlux, samples_today: u32, now: i64) -> QuotaInfo {
    let b = parse_quota(&p.base_text, &p.used_text, &[]);
    // The caller supplies standalone add-on fields when present via
    // `build_quota`; this default is used where no separate add-ons exist.
    QuotaInfo {
        date: crate::model::day_key(now),
        plan: b.plan,
        used_bytes: b.used_bytes,
        base_bytes: b.base_bytes,
        addon_bytes: b.addon_bytes,
        total_bytes: b.total_bytes,
        quota_text: b.quota_text,
        expires: p.expires.clone(),
        account_status: p.account_status.clone(),
        updated_ms: now,
        samples_today,
        addon_note: b.addon_note,
    }
}

/// Public helper used by tests and the engine to parse the full combination.
pub fn build_quota(
    p: &ParsedFlux,
    standalone_addons: &[String],
    samples_today: u32,
    now: i64,
) -> QuotaInfo {
    let b = parse_quota(&p.base_text, &p.used_text, standalone_addons);
    QuotaInfo {
        date: crate::model::day_key(now),
        plan: b.plan,
        used_bytes: b.used_bytes,
        base_bytes: b.base_bytes,
        addon_bytes: b.addon_bytes,
        total_bytes: b.total_bytes,
        quota_text: b.quota_text,
        expires: p.expires.clone(),
        account_status: p.account_status.clone(),
        updated_ms: now,
        samples_today,
        addon_note: b.addon_note,
    }
}

/// Parse the HTML page into a ParsedFlux, preserving separate add-on values.
pub fn parse_flux_html_fields(html: &str) -> FluxOutcome {
    let text = html_to_text(html);
    if !looks_like_flux_table(&text) {
        return parse_flux_text(&text);
    }
    let addons = extract_all_fields(&text, FIELD_ADDON);
    match parse_flux_text(&text) {
        FluxOutcome::Online(mut p) => {
            // Stash standalone add-ons in addon_note as a prefixed protocol so
            // the engine can combine them without changing ParsedFlux's public
            // display fields. (Kept simple: a separate helper returns both.)
            p.quota_text_original =
                format!("{}\u{1f}{}", p.quota_text_original, addons.join("\u{1e}"));
            FluxOutcome::Online(p)
        }
        other => other,
    }
}

pub fn split_addons(original: &str) -> (String, Vec<String>) {
    let mut it = original.splitn(2, '\u{1f}');
    let base = it.next().unwrap_or("").to_string();
    let addons = it
        .next()
        .map(|s| {
            s.split('\u{1e}')
                .filter(|x| !x.is_empty())
                .map(|x| x.to_string())
                .collect()
        })
        .unwrap_or_default();
    (base, addons)
}

pub fn fetch_flux_with_addons(client: &PortalClient) -> FluxOutcome {
    match client.request("POST", "/ac_portal/userflux", Some(""), Some(REFERER_PC)) {
        Ok(out) => {
            if (300..400).contains(&out.status) {
                if !same_origin_redirect(client, &out) {
                    return FluxOutcome::NotCampus(format!(
                        "门户会话查询被重定向到非校园网地址（HTTP {}）",
                        out.status
                    ));
                }
                return FluxOutcome::Offline(format!(
                    "门户会话无效（HTTP {}，可能已注销或会话过期）",
                    out.status
                ));
            }
            if matches!(out.status, 401 | 403 | 404) {
                return FluxOutcome::Offline(format!(
                    "门户会话无效（HTTP {}，可能已注销或会话过期）",
                    out.status
                ));
            }
            if out.status >= 400 {
                return FluxOutcome::Error(format!("流量查询返回 HTTP {}", out.status));
            }
            if out.body.trim().is_empty() {
                return FluxOutcome::Offline(
                    "门户未返回有效会话（HTTP 200，响应为空；可能已注销或会话过期）".into(),
                );
            }
            let text = html_to_text(&out.body);
            let addons = extract_all_fields(&text, FIELD_ADDON);
            match parse_flux_text(&text) {
                FluxOutcome::Online(mut p) => {
                    p.quota_text_original =
                        format!("{}\u{1f}{}", p.quota_text_original, addons.join("\u{1e}"));
                    FluxOutcome::Online(p)
                }
                FluxOutcome::Error(_) if looks_like_portal(&out.body) => FluxOutcome::Offline(
                    "门户返回认证页面而非会话数据（可能已注销或会话过期）".into(),
                ),
                other => other,
            }
        }
        Err(e) => FluxOutcome::Error(e),
    }
}

pub fn form_urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len() * 3);
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push('+'),
            other => out.push_str(&format!("%{:02X}", other)),
        }
    }
    out
}

pub fn login_form(username: &str, password: &str) -> String {
    format!(
        "opr=pwdLogin&userName={}&pwd={}&ipv4or6=&rememberPwd=0",
        form_urlencode(username),
        form_urlencode(password)
    )
}

#[derive(Debug, Clone, PartialEq)]
pub enum LoginOutcome {
    Success(String),
    PasswordRejected(String),
    TooFrequent(String),
    /// The portal says the account is frozen/restricted. This is a hard stop
    /// for automatic attempts, not an ordinary retryable login failure.
    AccountFrozen(String),
    AlreadyOnline(String),
    /// Aborted before/while sending credentials because the peer is not the
    /// verified campus portal. Treated as a non-campus pause, not a failure.
    NotCampus(String),
    Failed(String),
}

pub fn parse_login_response(status: u16, body: &str) -> LoginOutcome {
    if !(200..300).contains(&status) {
        return LoginOutcome::Failed(format!("登录接口返回 HTTP {}", status));
    }
    let trimmed = body.trim();
    let start = trimmed.find('{');
    let end = trimmed.rfind('}');
    let (Some(a), Some(b)) = (start, end) else {
        if trimmed.contains("登录成功") {
            return LoginOutcome::Success("门户返回登录成功".into());
        }
        return LoginOutcome::Failed("登录接口返回了无法识别的内容".into());
    };
    if a > b || b >= trimmed.len() {
        return LoginOutcome::Failed("登录接口返回了无法识别的内容".into());
    }
    let Some(raw) = trimmed.get(a..=b) else {
        return LoginOutcome::Failed("登录接口返回了无法识别的内容".into());
    };
    let mut val: Option<serde_json::Value> = serde_json::from_str(raw).ok();
    if val.is_none() {
        let converted = raw.replace('\'', "\"");
        val = serde_json::from_str(&converted).ok();
    }
    let Some(v) = val else {
        return LoginOutcome::Failed("登录接口返回的 JSON 无法解析".into());
    };
    let msg_raw = v
        .get("msg")
        .or_else(|| v.get("message"))
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim();
    // The portal is untrusted: keep UI/log/history text small and free of
    // terminal control characters (including ESC) before it leaves the parser.
    let msg: String = msg_raw
        .chars()
        .filter(|c| !c.is_control())
        .take(240)
        .collect();
    let success_flag = v.get("success").and_then(|x| x.as_bool()).unwrap_or(false)
        || v.get("success")
            .and_then(|x| x.as_str())
            .map(|s| s == "true" || s == "1")
            .unwrap_or(false)
        || v.get("success").and_then(|x| x.as_i64()) == Some(1);
    let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("");
    let lower = msg.to_ascii_lowercase();
    if success_flag {
        return LoginOutcome::Success(if msg.is_empty() {
            "门户返回登录成功".into()
        } else {
            msg
        });
    }
    if lower.contains("already") || msg.contains("已经在线") || msg.contains("已在线") {
        return LoginOutcome::AlreadyOnline(if msg.is_empty() {
            "已经在线".into()
        } else {
            msg
        });
    }
    if msg.contains("冻结") || msg.contains("已锁定") || lower.contains("frozen") {
        return LoginOutcome::AccountFrozen(if msg.is_empty() {
            "账号被门户冻结".into()
        } else {
            msg
        });
    }
    if msg.contains("频繁")
        || msg.contains("太多")
        || msg.contains("过快")
        || msg.contains("稍后再")
        || lower.contains("frequent")
    {
        return LoginOutcome::TooFrequent(if msg.is_empty() {
            "门户提示操作频繁".into()
        } else {
            msg
        });
    }
    if (msg.contains("密码")
        && (msg.contains("错")
            || msg.contains("不正确")
            || msg.contains("无效")
            || msg.contains("重新")
            || msg.contains("失败")))
        || msg.contains("用户名或密码")
        || lower.contains("wrong password")
        || lower.contains("invalid password")
    {
        return LoginOutcome::PasswordRejected(if msg.is_empty() {
            "密码被门户拒绝".into()
        } else {
            msg
        });
    }
    if action == "login" && msg.is_empty() {
        return LoginOutcome::Failed("门户未明确说明登录失败原因".into());
    }
    LoginOutcome::Failed(if msg.is_empty() {
        "门户拒绝了登录请求".into()
    } else {
        msg
    })
}

pub fn submit_login(
    client: &PortalClient,
    username: &str,
    password: &str,
) -> Result<LoginOutcome, String> {
    // Fail closed: no code path may transmit credentials unless this exact
    // portal session has positively passed the strict campus probe.
    if !client.campus_verified.get() {
        return Ok(LoginOutcome::NotCampus(
            "尚未通过校园网环境验证，已停止提交凭据".into(),
        ));
    }
    let body = login_form(username, password);
    let out = client.request(
        "POST",
        "/ac_portal/login.php",
        Some(&body),
        Some(REFERER_PC),
    )?;
    if (300..400).contains(&out.status) && !same_origin_redirect(client, &out) {
        return Ok(LoginOutcome::NotCampus(format!(
            "登录请求被重定向到非校园网地址（HTTP {}），已停止",
            out.status
        )));
    }
    Ok(parse_login_response(out.status, &out.body))
}

pub fn submit_logout(client: &PortalClient) -> Result<String, String> {
    let out = client.request(
        "POST",
        "/ac_portal/login.php",
        Some("opr=logout&ipv4or6="),
        Some(REFERER_PC),
    )?;
    if out.status >= 400 {
        return Err(format!("注销接口返回 HTTP {}", out.status));
    }
    let text = out.body.trim();
    if text.contains("注销成功")
        || text.contains("下线成功")
        || text.contains("\"success\":true")
        || text.contains("'success':true")
        || text.contains("'success': true")
        || text.contains("\"success\": true")
    {
        Ok("门户已注销旧会话".into())
    } else {
        Err("门户未明确确认注销（可能本来就未登录）".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flux_text(rows: &[(&str, &str)]) -> String {
        let mut html = String::from("<html><body><table>");
        for (k, v) in rows {
            html.push_str(&format!("<tr><td>{}</td><td>{}</td></tr>", k, v));
        }
        html.push_str("</table></body></html>");
        html_to_text(&html)
    }

    #[test]
    fn parses_table_with_split_cells() {
        let text = flux_text(&[
            ("用户名称：", "20234567"),
            ("日流量额：", "4G"),
            ("当天流量：", "2.4338G"),
            ("过期时间：", "永不过期"),
            ("帐号状态：", "正常"),
        ]);
        assert!(looks_like_flux_table(&text));
        match parse_flux_text(&text) {
            FluxOutcome::Online(p) => {
                assert_eq!(p.username, "20234567");
                assert_eq!(p.base_text, "4G");
                assert_eq!(p.used_text, "2.4338G");
                assert_eq!(p.expires, "永不过期");
                assert_eq!(p.account_status, "正常");
                let q = build_quota(&p, &[], 1, 0);
                assert_eq!(q.plan, PlanKind::Metered);
                assert_eq!(q.total_bytes, Some(4 * GIB));
                assert_eq!(
                    q.used_bytes.unwrap(),
                    (2.4338f64 * GIB as f64).round() as u64
                );
            }
            _ => panic!("expected online"),
        }
    }

    #[test]
    fn parses_inline_text_pairs() {
        let t = "用户名称：abc 日流量额：300MB 当天流量：50MB 过期时间：2027-01-01 帐号状态：正常";
        match parse_flux_text(t) {
            FluxOutcome::Online(p) => {
                assert_eq!(p.username, "abc");
                assert_eq!(p.base_text, "300MB");
                assert_eq!(p.used_text, "50MB");
                assert_eq!(p.expires, "2027-01-01");
                assert_eq!(p.account_status, "正常");
            }
            _ => panic!("expected online"),
        }
    }

    #[test]
    fn offline_messages() {
        match parse_flux_text("临时用户和未登录用户不能查看流量信息") {
            FluxOutcome::Offline(_) => {}
            _ => panic!("expected offline"),
        }
        // A manual logout may return an empty body, a redirect body, or a
        // longer login notice after the first 160 characters. None of these
        // may be misreported as a changed traffic-table structure.
        assert!(matches!(parse_flux_text(""), FluxOutcome::Offline(_)));
        assert!(matches!(
            parse_flux_text("   \r\n\t "),
            FluxOutcome::Offline(_)
        ));
        assert!(matches!(
            parse_flux_text("请先登录后查看流量信息"),
            FluxOutcome::Offline(_)
        ));
        let long_notice = format!("{}会话已过期，请重新登录", "提示".repeat(100));
        assert!(matches!(
            parse_flux_text(&long_notice),
            FluxOutcome::Offline(_)
        ));
        assert!(flux_offline_hint("Session expired, please login again").is_some());
        match parse_flux_text("<html><body>维护中</body></html>") {
            FluxOutcome::Error(_) => {}
            _ => panic!("expected error"),
        }
    }

    #[test]
    fn gbk_error_table_after_manual_logout_is_offline_not_parser_error() {
        // Raw shape captured from the real portal's userflux endpoint after a
        // manual logout on 2026-12-15. It is GBK, HTTP 200, and has none of
        // the old "未登录" wording; it must still lead to re-authentication.
        let html = "<table width=\"100%\" border=\"0\" cellpadding=\"3\" cellspacing=\"1\" bgcolor=\"#edeeee\"> <tr> <td>错误信息：网络异常，请重试！</td> </tr></table>";
        let (encoded, _, had_errors) = encoding_rs::GB18030.encode(html);
        assert!(!had_errors);
        let decoded = decode_body(&encoded);
        assert!(decoded.contains("错误信息：网络异常，请重试！"));
        let text = html_to_text(&decoded);
        match parse_flux_text(&text) {
            FluxOutcome::Offline(reason) => {
                assert!(reason.contains("门户返回错误提示"));
                assert!(reason.contains("网络异常"));
            }
            _ => panic!("logged-out GBK error table must be an invalid session, not a parser error"),
        }
        assert!(matches!(
            parse_flux_text("错误信息：账号被冻结，请联系管理员"),
            FluxOutcome::Offline(_)
        ));
    }

    #[test]
    fn inclusive_and_additive_addons() {
        let p = ParsedFlux {
            username: "u".into(),
            base_text: "4G（含加购2G）".into(),
            used_text: "1G".into(),
            expires: "永不过期".into(),
            account_status: "正常".into(),
            quota_text_original: String::new(),
        };
        let q = build_quota(&p, &[], 1, 0);
        assert_eq!(q.base_bytes, Some(2 * GIB));
        assert_eq!(q.addon_bytes, Some(2 * GIB));
        assert_eq!(q.total_bytes, Some(4 * GIB));

        let p2 = ParsedFlux {
            base_text: "4G+加购2G".into(),
            ..p.clone()
        };
        let q2 = build_quota(&p2, &[], 1, 0);
        assert_eq!(q2.base_bytes, Some(4 * GIB));
        assert_eq!(q2.addon_bytes, Some(2 * GIB));
        assert_eq!(q2.total_bytes, Some(6 * GIB));
    }

    #[test]
    fn standalone_addons_accumulate() {
        let p = ParsedFlux {
            username: "u".into(),
            base_text: "4G".into(),
            used_text: "1G".into(),
            expires: "永不过期".into(),
            account_status: "正常".into(),
            quota_text_original: String::new(),
        };
        let q = build_quota(&p, &["1G".into(), "512MB".into()], 1, 0);
        assert_eq!(q.base_bytes, Some(4 * GIB));
        assert_eq!(q.addon_bytes, Some(GIB + 512 * MIB));
        assert_eq!(q.total_bytes, Some(4 * GIB + GIB + 512 * MIB));
        assert_eq!(q.plan, PlanKind::Metered);
    }

    #[test]
    fn zero_and_unlimited() {
        let p = ParsedFlux {
            username: "u".into(),
            base_text: "0".into(),
            used_text: "0".into(),
            expires: "".into(),
            account_status: "正常".into(),
            quota_text_original: String::new(),
        };
        assert_eq!(build_quota(&p, &[], 1, 0).plan, PlanKind::Zero);
        let p2 = ParsedFlux {
            base_text: "不限量".into(),
            ..p.clone()
        };
        let q = build_quota(&p2, &[], 1, 0);
        assert_eq!(q.plan, PlanKind::Unlimited);
        assert_eq!(q.total_bytes, None);
        let p3 = ParsedFlux {
            base_text: "加购说明文字".into(),
            ..p.clone()
        };
        assert_eq!(build_quota(&p3, &[], 1, 0).plan, PlanKind::Unknown);
    }

    #[test]
    fn standalone_html_fields_accumulate() {
        let html = "<table>\
          <tr><td>用户名称：</td><td>u1</td><td>日流量额：</td><td>4G</td><td>当天流量：</td><td>1G</td></tr>\
          <tr><td>加购流量1：</td><td>1G</td><td>加购流量2：</td><td>2G</td></tr>\
          <tr><td>过期时间：</td><td>永不过期</td><td>帐号状态：</td><td>正常</td></tr></table>";
        let text = html_to_text(html);
        let adds = extract_all_fields(&text, FIELD_ADDON);
        assert_eq!(adds, vec!["1G".to_string(), "2G".to_string()]);
        match parse_flux_text(&text) {
            FluxOutcome::Online(p) => {
                let q = build_quota(&p, &adds, 1, 0);
                assert_eq!(q.total_bytes, Some(7 * GIB));
                assert_eq!(q.addon_bytes, Some(3 * GIB));
            }
            _ => panic!("expected online"),
        }
    }

    #[test]
    fn login_responses() {
        assert_eq!(
            parse_login_response(200, "{'success':true,'msg':'登录成功','action':'login'}"),
            LoginOutcome::Success("登录成功".into())
        );
        assert!(matches!(
            parse_login_response(200, "{'success':false,'msg':'密码错误','action':'login'}"),
            LoginOutcome::PasswordRejected(_)
        ));
        assert!(matches!(
            parse_login_response(200, "{'success':false,'msg':'操作过于频繁，请稍后再试'}"),
            LoginOutcome::TooFrequent(_)
        ));
        assert!(matches!(
            parse_login_response(200, "{'success':false,'msg':'用户testuser被冻结，冻结剩余60s'}"),
            LoginOutcome::AccountFrozen(_)
        ));
        assert!(matches!(
            parse_login_response(200, "{'success':false,'msg':'user not found'}"),
            LoginOutcome::Failed(_)
        ));
        assert!(matches!(
            parse_login_response(200, "{'success':true,'msg':'已经在线'}"),
            LoginOutcome::Success(_)
        ));
        assert!(matches!(
            parse_login_response(200, "{'success':false,'msg':'已经在线'}"),
            LoginOutcome::AlreadyOnline(_)
        ));
        assert!(matches!(
            parse_login_response(404, "Not Found"),
            LoginOutcome::Failed(_)
        ));
    }

    #[test]
    fn portal_markers() {
        assert!(looks_like_portal("<html><title>上网认证系统</title><script>location.href='/ac_portal/needauth.html'</script></html>"));
        assert!(looks_like_portal(
            "<p>上网认证系统</p><input type='password' name='pwd'>"
        ));
        assert!(!looks_like_portal(
            "<html><body>Welcome to hotel wifi</body></html>"
        ));
        assert!(!looks_like_portal("<html><body>hello login</body></html>"));
    }

    #[test]
    fn only_same_origin_http_redirects_are_trusted() {
        // Real campus gateway: GET / -> 302 http://1.1.1.2:80/index.htm.
        assert_eq!(
            same_origin_path("1.1.1.2", 80, "http://1.1.1.2:80/index.htm").as_deref(),
            Some("/index.htm")
        );
        assert_eq!(
            same_origin_path("1.1.1.2", 80, "http://1.1.1.2/index.htm?x=1#frag").as_deref(),
            Some("/index.htm?x=1")
        );
        assert_eq!(
            same_origin_path("1.1.1.2", 80, "/ac_portal/needauth.html").as_deref(),
            Some("/ac_portal/needauth.html")
        );
        // Public 1.1.1.2 observed on a phone hotspot in Dec 2026:
        // 301 Location: https://one.one.one.one/family (Server: cloudflare).
        for bad in [
            "https://one.one.one.one/family",
            "http://one.one.one.one/family",
            "https://1.1.1.2/family",
            "http://1.1.1.2.evil.example/index.htm",
            "http://1.1.1.2:443/index.htm",
            "http://1.1.1.2:8080/index.htm",
            "http://1.1.1.2@evil.example/index.htm",
            "//one.one.one.one/family",
            "/\\evil.example/x",
            "http:\\\\evil.example\\x",
            "index.htm",
            "/ok\r\nX-Injected: 1",
        ] {
            assert_eq!(same_origin_path("1.1.1.2", 80, bad), None, "accepted {bad:?}");
        }
    }

    #[test]
    fn redirect_alone_is_not_a_portal_marker() {
        // The old probe treated every 3xx as campus. An empty redirect body
        // (Cloudflare) or an arbitrary hotspot landing page must not qualify.
        assert!(!looks_like_portal(""));
        assert!(!looks_like_portal("<html><body>Welcome to hotel wifi login</body></html>"));
        assert!(looks_like_portal(
            "<title>上网认证系统</title><script>window.location.href='/ac_portal/needauth.html'</script>"
        ));
    }

    #[test]
    fn form_encoding() {
        assert_eq!(form_urlencode("a b+c&学"), "a+b%2Bc%26%E5%AD%A6");
        assert!(login_form("u", "p")
            .starts_with("opr=pwdLogin&userName=u&pwd=p&ipv4or6=&rememberPwd=0"));
    }

    #[test]
    fn malformed_login_json_does_not_panic() {
        for body in ["}xx{", "{", "}", "{x}tail{", "\u{1f600}{x}"] {
            assert!(matches!(parse_login_response(200, body), LoginOutcome::Failed(_)));
        }
        assert!(matches!(parse_login_response(302, "{}"), LoginOutcome::Failed(_)));
        assert!(matches!(parse_login_response(500, "{\"msg\":\"x\"}"), LoginOutcome::Failed(_)));
    }

    #[test]
    fn malformed_entities_stay_linear_and_bounded() {
        let input = "&".repeat(20_000);
        assert_eq!(decode_entities(&input).len(), input.len());
        assert_eq!(decode_entities("a&amp;b&#x4E2D;&unknown;"), "a&b中&unknown;");
    }

    #[test]
    fn sum_sizes_handles_multiple_and_ignores_words() {
        assert_eq!(sum_portal_sizes("1G+512MB"), Some(GIB + 512 * MIB));
        assert_eq!(sum_portal_sizes("2G，1G"), Some(3 * GIB));
        assert_eq!(sum_portal_sizes("说明文字"), None);
        assert_eq!(sum_portal_sizes("不限量"), None);
        let _ = (parse_flux_html_fields(""), split_addons(""));
    }
}
