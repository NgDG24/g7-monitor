//! HTTP API: `/api/stats`, `/api/history`, `/api/processes`, `/api/logs`,
//! `/api/export.csv`, `/api/settings`, `/api/action` and the static dashboard.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};

use crate::alerts::{self, AlertInput};
use crate::config::Config;
use crate::docker;
use crate::notify;
use crate::pricing::{
    calc_cost, calc_vnd, days_in_month, format_amount, format_money, now_unix, round1, round3,
    round6, round_money, vn_date,
};
use crate::settings::{save_setting, Settings};
use crate::state::App;
use crate::sysfs::{combined, run};

pub const KEEP_SECS: i64 = 7 * 24 * 3600;
pub const SAMPLE_SECS: i64 = 30;
pub const MAX_LOG_LINES: usize = 200;

/// Message returned when a non-waking SMART refresh finds the HDD parked.
pub const SMART_STANDBY_MSG: &str =
    "HDD is in STANDBY — skipped SMART probe to avoid waking drive (cached SMART retained)";

// ----------------------------------------------------------------- security

/// Constant-time-ish string comparison, so a wrong token does not leak its
/// prefix through response timing.
fn secret_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..a.len().max(b.len()) {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

/// Host part of a `Host` header or `Origin` URL, lowercased and without a port.
pub fn host_of(value: &str) -> Option<String> {
    let v = value.trim();
    if v.is_empty() {
        return None;
    }
    let after_scheme = match v.split_once("://") {
        Some((_, rest)) => rest,
        None => v,
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .rsplit('@')
        .next()
        .unwrap_or("");
    let host = if let Some(rest) = authority.strip_prefix('[') {
        match rest.split_once(']') {
            Some((h, _)) => format!("[{h}]"),
            None => authority.to_string(),
        }
    } else {
        authority.split(':').next().unwrap_or("").to_string()
    };
    let host = host.trim().trim_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// Lightweight CSRF guard for the mutating endpoints.
///
/// A browser always sends `Origin` on cross-origin `POST`; a CLI or `curl`
/// usually sends none. So: no `Origin` → allow, matching host → allow,
/// otherwise reject. Loopback origins are always accepted (local dashboard,
/// SSH tunnels, `curl` from the same box through a proxy).
pub fn origin_allowed(headers: &HeaderMap) -> bool {
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let origin = origin.trim();
    if origin.is_empty() {
        return true;
    }
    let Some(origin_host) = host_of(origin) else {
        // opaque origin (`null`) or garbage: treat as cross-origin
        return false;
    };
    let host_header = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .and_then(host_of);
    if let Some(host) = host_header {
        if host == origin_host {
            return true;
        }
    }
    matches!(origin_host.as_str(), "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

fn bearer_token(headers: &HeaderMap) -> Option<String> {
    if let Some(raw) = headers.get("x-api-token").and_then(|v| v.to_str().ok()) {
        let t = raw.trim();
        if !t.is_empty() {
            return Some(t.to_string());
        }
    }
    let raw = headers.get(header::AUTHORIZATION)?.to_str().ok()?.trim();
    let (scheme, token) = raw.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer") {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        None
    } else {
        Some(token.to_string())
    }
}

/// Gate for `POST /api/action`, `POST /api/settings` and `GET /api/logs`.
///
/// When no token is configured the endpoints stay open (previous behaviour);
/// when one is configured a missing/wrong token is `401` and a cross-origin
/// browser request is `403`.
pub fn authorize(cfg: &Config, headers: &HeaderMap) -> Result<(), (StatusCode, String)> {
    if cfg.auth_required() {
        let expected = cfg.api_token.as_deref().unwrap_or("");
        match bearer_token(headers) {
            Some(token) if secret_eq(&token, expected) => {}
            Some(_) => {
                return Err(deny(StatusCode::UNAUTHORIZED, "invalid API token"));
            }
            None => {
                return Err(deny(
                    StatusCode::UNAUTHORIZED,
                    "missing API token: send 'Authorization: Bearer <token>' or 'X-API-Token: <token>'",
                ));
            }
        }
    }
    if !origin_allowed(headers) {
        return Err(deny(
            StatusCode::FORBIDDEN,
            "cross-origin request refused: Origin does not match the Host header",
        ));
    }
    Ok(())
}

/// JSON error body for a rejected request.
fn denied(err: (StatusCode, String)) -> (StatusCode, Json<Value>) {
    (err.0, Json(json!({ "ok": false, "error": err.1 })))
}

// ------------------------------------------------------------------ energy

/// Today / month / 30-day energy and cost, with a partial-day projection.
pub fn energy_report(app: &Arc<App>) -> Value {
    let ts = now_unix();
    let today = vn_date(ts);
    let month = today[..7].to_string();
    let pending = app.pending_kwh.lock().map(|p| *p).unwrap_or(0.0);
    let settings = app.settings_snapshot();

    let mut today_kwh = 0.0_f64;
    let mut month_kwh = 0.0_f64;
    let mut recent: Vec<(String, f64)> = Vec::new();
    let mut first_ts: Option<i64> = None;
    if let Ok(db) = app.db.lock() {
        if let Ok(v) = db.query_row("SELECT MIN(ts) FROM samples", [], |r| r.get::<_, Option<i64>>(0)) {
            first_ts = v;
        }
        if let Ok(v) = db.query_row(
            "SELECT COALESCE(kwh,0) FROM energy_daily WHERE day = ?1",
            rusqlite::params![today],
            |r| r.get::<_, f64>(0),
        ) {
            today_kwh = v;
        }
        if let Ok(v) = db.query_row(
            "SELECT COALESCE(SUM(kwh),0) FROM energy_daily WHERE day LIKE ?1",
            rusqlite::params![format!("{month}%")],
            |r| r.get::<_, f64>(0),
        ) {
            month_kwh = v;
        }
        if let Ok(mut st) =
            db.prepare("SELECT day, kwh FROM energy_daily WHERE day >= ?1 ORDER BY day")
        {
            if let Ok(rows) = st.query_map(rusqlite::params![vn_date(ts - 7 * 86400)], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
            }) {
                for row in rows.flatten() {
                    recent.push(row);
                }
            }
        }
    }
    today_kwh += pending;
    month_kwh += pending;

    // Extrapolate today's partial accumulation to a full day. The window starts at
    // either VN midnight or the first stored sample, whichever is later, so a
    // server started mid-day does not report a nearly-zero projection.
    let today_start = (ts + 7 * 3600).div_euclid(86400) * 86400 - 7 * 3600;
    let acc_start = first_ts.map(|f| f.max(today_start)).unwrap_or(today_start);
    let acc_secs = (ts - acc_start).max(60) as f64;
    let day_frac = if acc_secs < 86400.0 { (86400.0 / acc_secs).min(1440.0) } else { 1.0 };
    let mut sum = 0.0;
    let mut n = 0.0;
    for (day, kwh) in &recent {
        sum += if *day == today { kwh * day_frac } else { *kwh };
        n += 1.0;
    }
    // fall back to the live wattage while there is not enough history yet
    let avg_daily = if n > 0.0 && sum > 0.0 {
        sum / n
    } else {
        app.live_num("power", "wall_w").unwrap_or(0.0) * 24.0 / 1000.0
    };
    let proj30_kwh = avg_daily * 30.0;
    let proj_month_kwh = avg_daily * days_in_month(&month) as f64;

    json!({
        "today_kwh": round6(today_kwh),
        "month_kwh": round6(month_kwh),
        "proj_month_kwh": round3(proj_month_kwh),
        "proj30_kwh": round3(proj30_kwh),
        // legacy VND keys keep working for existing clients ...
        "today_vnd": calc_vnd(&settings, today_kwh).round(),
        "month_vnd": calc_vnd(&settings, month_kwh).round(),
        "proj_month_vnd": calc_vnd(&settings, proj_month_kwh).round(),
        "proj30_vnd": calc_vnd(&settings, proj30_kwh).round(),
        // ... and these follow the configured currency and its decimals
        "today_cost": round_money(&settings, calc_cost(&settings, today_kwh)),
        "month_cost": round_money(&settings, calc_cost(&settings, month_kwh)),
        "proj_month_cost": round_money(&settings, calc_cost(&settings, proj_month_kwh)),
        "projected_30d_cost": round_money(&settings, calc_cost(&settings, proj30_kwh)),
        "currency_code": settings.currency_code,
        "currency_symbol": settings.currency_symbol,
        "currency_decimals": settings.currency_decimals,
        "preset": settings.preset,
        "today_cost_label": format_money(&settings, calc_cost(&settings, today_kwh)),
        "rate_desc": settings.rate_desc(),
        "avg_daily_kwh": round3(avg_daily),
        "days_of_data": n,
        "acc_start_ts": acc_start,
        "today_scale": round1(day_frac),
        "month": month,
    })
}

// ------------------------------------------------------------------- alerts

/// Build the alert input from the last collected telemetry.
pub fn alert_input(app: &Arc<App>) -> AlertInput {
    // `disks` and `services` are arrays at the top level of the live snapshot, so
    // they are read as whole sections (`live_val` takes a key *inside* a section).
    let live = app.live.read().map(|l| l.clone()).unwrap_or(Value::Null);
    let disks = live.get("disks").cloned().unwrap_or(Value::Null);
    let disk = |key: &str| -> Value {
        disks
            .as_array()
            .and_then(|a| {
                a.iter()
                    .find(|d| d.get("key").and_then(|k| k.as_str()) == Some(key))
                    .cloned()
            })
            .unwrap_or(Value::Null)
    };
    let smart_field = |key: &str, field: &str| -> Value {
        disk(key)
            .get("smart")
            .and_then(|s| s.get(field))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let pct = |key: &str| disk(key).get("pct").and_then(|v| v.as_f64());
    let text = |key: &str, field: &str| {
        smart_field(key, field).as_str().map(|s| s.to_string())
    };

    let inactive = live
        .get("services")
        .cloned()
        .unwrap_or(Value::Null)
        .as_array()
        .map(|arr| {
            arr.iter()
                .filter(|s| s.get("active").and_then(|a| a.as_bool()) == Some(false))
                .filter_map(|s| {
                    let unit = s.get("unit")?.as_str()?.to_string();
                    let label = s
                        .get("label")
                        .and_then(|l| l.as_str())
                        .unwrap_or(&unit)
                        .to_string();
                    Some((unit, label))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();

    AlertInput {
        cpu_temp: app.live_num("temps", "cpu"),
        gpu_temp: app.live_num("gpu", "temp"),
        ssd_used_pct: pct("ssd"),
        hdd_used_pct: pct("hdd"),
        ssd_health: text("ssd", "health"),
        ssd_reallocated: smart_field("ssd", "reallocated").as_f64(),
        hdd_health: text("hdd", "health"),
        hdd_reallocated: smart_field("hdd", "reallocated").as_f64(),
        inactive_services: inactive,
        battery_health_pct: app.live_num("battery", "health_pct"),
        battery_capacity_pct: app.live_num("battery", "capacity"),
        battery_status: app.live_str("battery", "status"),
        battery_charge_limit_pct: app.live_num("battery", "end_threshold"),
    }
}

// ------------------------------------------------------------------ actions

#[derive(Debug, PartialEq, Clone)]
pub enum PlannedAction {
    Service { verb: String, unit: String },
    Spindown,
    Smart,
    Power { verb: &'static str },
    /// Send SIGTERM to one process (`process_kill`).
    ProcessKill(u32),
    /// Start / stop / restart one Docker container.
    Docker { verb: &'static str, id: String },
}

pub type ActionError = (StatusCode, String);

fn deny(code: StatusCode, msg: &str) -> ActionError {
    (code, msg.to_string())
}

/// Process names that must never be signalled from the dashboard: losing any of
/// them can cut network access, log the operator out, or kill the monitor.
///
/// A trailing `*` is a prefix match. `comm` is truncated to 15 bytes by the
/// kernel, so long entries are also matched on their truncated form.
pub const PROTECTED_COMMS: &[&str] = &[
    "systemd",
    "systemd-logind",
    "systemd-journald",
    "systemd*",
    "init",
    "sshd",
    "sshd-session",
    "tailscaled",
    "g7-monitor",
    "dockerd",
    "containerd",
    "dbus-daemon",
    "smbd",
    "nmbd",
    "hd-idle",
    "logind",
    "cockpit*",
    "gnome-remote-desktop*",
    "Xorg",
    "gnome-shell",
];

/// Kernel `comm` is at most `TASK_COMM_LEN - 1` bytes.
pub const COMM_MAX: usize = 15;

/// True when `comm` names a service the dashboard refuses to touch.
pub fn protected_comm(comm: &str) -> bool {
    let comm = comm.trim();
    if comm.is_empty() {
        return false;
    }
    PROTECTED_COMMS.iter().any(|pattern| {
        if let Some(prefix) = pattern.strip_suffix('*') {
            comm.starts_with(prefix) || (comm.len() >= COMM_MAX && prefix.starts_with(comm))
        } else if comm == *pattern {
            true
        } else {
            // long names arrive truncated, e.g. `systemd-journal`
            comm.len() >= COMM_MAX && pattern.starts_with(comm)
        }
    })
}

/// A PID target is a plain decimal number, nothing else.
pub fn parse_pid(target: &str) -> Result<u32, ActionError> {
    let t = target.trim();
    match t.parse::<u32>() {
        Ok(pid) if !t.is_empty() && t.len() <= 10 && t.bytes().all(|b| b.is_ascii_digit()) => {
            Ok(pid)
        }
        _ => Err(deny(StatusCode::BAD_REQUEST, "target must be a numeric PID")),
    }
}

/// Pure safety guard for `process_kill`.
///
/// `403` for PID 0/1, the monitor itself, a protected service name and kernel
/// threads (empty `cmdline`); `400` when the target is not a number.
pub fn guard_process_kill(
    target: &str,
    own_pid: u32,
    cmdline: &str,
    comm: &str,
) -> Result<u32, ActionError> {
    let pid = parse_pid(target)?;
    if pid <= 1 {
        return Err(deny(
            StatusCode::FORBIDDEN,
            "refusing to signal PID 0/1 (init/system)",
        ));
    }
    if pid == own_pid {
        return Err(deny(
            StatusCode::FORBIDDEN,
            "refusing to signal the monitor itself",
        ));
    }
    if protected_comm(comm) {
        return Err(deny(
            StatusCode::FORBIDDEN,
            &format!("refusing to signal a protected service ({comm})"),
        ));
    }
    if cmdline.trim().is_empty() {
        return Err(deny(
            StatusCode::FORBIDDEN,
            &format!("refusing to signal kernel thread (PID {pid})"),
        ));
    }
    Ok(pid)
}

/// Read `/proc/<pid>` and apply the guard before anything is signalled.
pub fn validate_process_kill(target: &str) -> Result<u32, ActionError> {
    let pid = parse_pid(target)?;
    // `/proc/0` does not exist, so without this check PID 0 would come back as a
    // 400 "no such process" instead of the 403 the guard promises for PID 0/1.
    if pid <= 1 {
        return Err(deny(
            StatusCode::FORBIDDEN,
            "refusing to signal PID 0/1 (init/system)",
        ));
    }
    let base = Path::new("/proc").join(pid.to_string());
    let Ok(raw) = std::fs::read(base.join("cmdline")) else {
        return Err(deny(
            StatusCode::BAD_REQUEST,
            &format!("no such process: PID {pid}"),
        ));
    };
    let cmdline = String::from_utf8_lossy(&raw).replace('\0', " ").trim().to_string();
    let comm = std::fs::read_to_string(base.join("comm"))
        .unwrap_or_default()
        .trim()
        .to_string();
    guard_process_kill(target, std::process::id(), &cmdline, &comm)
}

/// Pure allowlist validation; nothing here trusts the client.
///
/// Protected units (SSH, Tailscale, the monitor itself, ...) always get 403,
/// unknown units and unknown actions get 400.
pub fn validate_action(cfg: &Config, action: &str, target: &str) -> Result<PlannedAction, ActionError> {
    let unit = target.trim();
    match action.trim() {
        "service_restart" | "service_start" | "service_stop" => {
            let verb = action.trim().trim_start_matches("service_").to_string();
            if unit.is_empty() {
                return Err(deny(StatusCode::BAD_REQUEST, "target (unit) is required"));
            }
            if cfg.is_protected(unit) {
                return Err(deny(
                    StatusCode::FORBIDDEN,
                    &format!("{unit} is protected: refusing to {verb} it (lockout protection)"),
                ));
            }
            match cfg.manageable_unit(unit) {
                Some(canonical) => Ok(PlannedAction::Service { verb, unit: canonical }),
                None => Err(deny(
                    StatusCode::BAD_REQUEST,
                    &format!("{unit} is not in the actionable allowlist"),
                )),
            }
        }
        "process_kill" => validate_process_kill(unit).map(PlannedAction::ProcessKill),
        "docker_start" | "docker_stop" | "docker_restart" => {
            if unit.is_empty() {
                return Err(deny(
                    StatusCode::BAD_REQUEST,
                    "target (container id or name) is required",
                ));
            }
            if !docker::valid_container_id(unit) {
                return Err(deny(
                    StatusCode::BAD_REQUEST,
                    &format!("{unit} is not a valid container id or name"),
                ));
            }
            // Plan-time guard: the id we can read from this process' cgroup or
            // mount table is the authoritative one. It cannot know Docker names,
            // so `execute_docker` repeats the check after `resolve_id`.
            if let Some(own) = docker::own_container_id() {
                if docker::same_container(&own, unit) {
                    return Err(deny(
                        StatusCode::FORBIDDEN,
                        "refusing to act on the container running g7-monitor",
                    ));
                }
            }
            let verb = match action.trim() {
                "docker_start" => "start",
                "docker_stop" => "stop",
                _ => "restart",
            };
            Ok(PlannedAction::Docker {
                verb,
                id: unit.to_string(),
            })
        }
        "hdd_spindown" => Ok(PlannedAction::Spindown),
        "refresh_smart" => Ok(PlannedAction::Smart),
        "reboot" => Ok(PlannedAction::Power { verb: "reboot" }),
        "poweroff" => Ok(PlannedAction::Power { verb: "poweroff" }),
        other => Err(deny(
            StatusCode::BAD_REQUEST,
            &format!("unknown action: {other}"),
        )),
    }
}

/// `refresh_smart` only wakes a parked HDD when the caller explicitly asks for
/// it with `"force": true`. Anything else (missing key, `false`, `null`, a
/// string) keeps the probe non-waking, which is the whole point of the action.
pub fn smart_force(body: &Value) -> bool {
    body.get("force").and_then(|v| v.as_bool()).unwrap_or(false)
}

/// The `standby_safe` flag handed to `smartctl` (`-n standby`) for a request.
pub fn smart_probe_standby_safe(body: &Value) -> bool {
    !smart_force(body)
}

/// Unit a log request may read, or `None` when it is not allowlisted.
pub fn log_unit(cfg: &Config, requested: &str) -> Option<String> {
    let want = requested.trim().to_ascii_lowercase();
    if want.is_empty() {
        return None;
    }
    let base = want.strip_suffix(".service").unwrap_or(&want).to_string();
    cfg.loggable_units().into_iter().find(|unit| {
        let unit_base = unit.strip_suffix(".service").unwrap_or(unit);
        *unit == want || (unit_base == base && !want.contains(".socket") && !unit.contains(".socket"))
    })
}

// ----------------------------------------------------------------- CSV export

/// `date,kwh,cost,currency,pricing_mode` rows for every stored day.
///
/// `cost` is written with the configured decimals and no symbol, so a
/// spreadsheet reads it as a number whatever the currency is.
pub fn build_csv(days: &[(String, f64)], settings: &Settings) -> String {
    let mut out = String::from(CSV_HEADER);
    for (day, kwh) in days {
        out.push_str(&format!(
            "{},{:.6},{},{},{}\n",
            csv_field(day),
            kwh,
            format_amount(settings, calc_cost(settings, *kwh)),
            csv_field(&settings.currency_code),
            csv_field(&settings.pricing_mode)
        ));
    }
    out
}

/// Header of `/api/export.csv`.
pub const CSV_HEADER: &str = "date,kwh,cost,currency,pricing_mode\n";

fn csv_field(value: &str) -> String {
    if value.contains(',') || value.contains('"') || value.contains('\n') {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

// ------------------------------------------------------------------ handlers

pub fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "application/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "svg" => "image/svg+xml",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "gif" => "image/gif",
        "ico" => "image/x-icon",
        "txt" => "text/plain; charset=utf-8",
        "csv" => "text/csv; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Serve the compiled dashboard from `web_dir`, falling back to `index.html`
/// so client-side routes keep working.
pub async fn static_files(State(app): State<Arc<App>>, uri: Uri) -> Response {
    static_file_response(&app.cfg.web_dir, uri.path())
}

pub fn static_file_response(web_dir: &Path, uri_path: &str) -> Response {
    let mut rel = uri_path.trim_start_matches('/').to_string();
    if rel.is_empty() {
        rel = "index.html".to_string();
    }
    if rel.contains("..") || rel.contains('\\') {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "not found",
        )
            .into_response();
    }
    let candidate = web_dir.join(&rel);
    // A hashed asset that does not exist must be a hard 404: falling back to
    // index.html would hand HTML to a `import()` and break the whole bundle.
    let wants_asset = rel.starts_with("assets/");
    let (path, is_asset) = if candidate.is_file() {
        (candidate, wants_asset)
    } else if wants_asset {
        return (
            StatusCode::NOT_FOUND,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            "not found",
        )
            .into_response();
    } else {
        (web_dir.join("index.html"), false)
    };
    match std::fs::read(&path) {
        Ok(bytes) => {
            let cache = if is_asset {
                "public, max-age=31536000, immutable"
            } else {
                "no-cache"
            };
            (
                [
                    (header::CONTENT_TYPE, mime_for(&path)),
                    (header::CACHE_CONTROL, cache),
                ],
                bytes,
            )
                .into_response()
        }
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
            format!(
                "web dashboard not found in {} - build `web/` and copy dist/* there",
                web_dir.display()
            ),
        )
            .into_response(),
    }
}

/// Prefer the Tailscale address (reachable from anywhere on the tailnet) and
/// fall back to the LAN address. Both are runtime values, never hardcoded.
fn pick_addr(tailscale_ip: Option<&str>, lan_ip: Option<&str>) -> Option<String> {
    [tailscale_ip, lan_ip]
        .into_iter()
        .flatten()
        .find(|s| !s.trim().is_empty())
        .map(|s| s.to_string())
}

pub async fn api_stats(State(app): State<Arc<App>>) -> Json<Value> {
    let mut out = app.live.read().map(|l| l.clone()).unwrap_or_else(|_| json!({}));
    if !out.is_object() {
        out = json!({});
    }
    let settings = app.settings_snapshot();
    // the operator's own thresholds apply here too, so a CPU/GPU/disk limit set
    // in /api/settings changes the dashboard alerts and the webhooks together
    let alerts = alerts::evaluate_with(&alert_input(&app), &settings.thresholds());
    let tailscale_ip = app.live_str("addrs", "tailscale_ip");
    let lan_ip = app.live_str("addrs", "lan_ip");
    let addr = pick_addr(tailscale_ip.as_deref(), lan_ip.as_deref());
    // the net section is collected by its own thread; fill in the addresses so
    // clients can show them next to the throughput without reading `addrs`.
    if out.get("net").map(|n| n.is_object()).unwrap_or(false) {
        out["net"]["tailscale_ip"] = json!(tailscale_ip);
        out["net"]["lan_ip"] = json!(lan_ip);
    }

    out["ts"] = json!(now_unix());
    out["today_vn"] = json!(vn_date(now_unix()));
    out["host"] = json!(app.cfg.host());
    out["addr"] = json!(addr);
    out["uptime_sec"] = json!(crate::sysfs::read_uptime());
    out["energy"] = energy_report(&app);
    out["settings"] = settings.to_json();
    // Docker is optional: with no socket the section is present but empty, so
    // clients never have to special-case a missing key.
    if out.get("docker").is_none() {
        out["docker"] = docker::unavailable();
    }
    out["currency_code"] = json!(settings.currency_code);
    out["currency_symbol"] = json!(settings.currency_symbol);
    out["currency_decimals"] = json!(settings.currency_decimals);
    out["preset"] = json!(settings.preset);
    out["fixed_rate"] = json!(settings.fixed_rate_vnd);
    out["tiers"] = json!(settings.evn_tiers_vnd);
    out["webhook_enabled"] = json!(settings.webhook_enabled);
    out["webhook_configured"] = json!(settings.webhook_configured());
    out["webhook_url_masked"] = json!(settings.webhook_url_masked());
    out["last_notification"] = app.last_notification();
    out["alerts"] = alerts::to_json(&alerts);
    out["alerts_summary"] = alerts::summary(&alerts);
    // Deployment / retention metadata: clients render these instead of keeping
    // their own hardcoded copies.
    out["meta"] = json!({
        "version": env!("CARGO_PKG_VERSION"),
        "retention_days": KEEP_SECS / 86_400,
        "sample_interval_sec": SAMPLE_SECS,
        "history_keep_secs": KEEP_SECS,
        "max_log_lines": MAX_LOG_LINES,
        "bind": app.cfg.bind,
        "auth_required": app.cfg.auth_required(),
        "managed_services": app.cfg.managed_services,
        "monitored_only_services": app.cfg.monitored_only_services,
        "protected_units": app.cfg.protected_units(),
        "platform_base_w": settings.platform_base_w,
    });
    // flat convenience fields for lightweight clients
    out["wall_w"] = out["power"]["wall_w"].clone();
    out["cpu_temp"] = out["temps"]["cpu"].clone();
    out["gpu_temp"] = out["gpu"]["temp"].clone();
    out["net_rx_bps"] = out["net"]["rx_bytes_per_sec"].clone();
    out["net_tx_bps"] = out["net"]["tx_bytes_per_sec"].clone();
    Json(out)
}

pub async fn api_history(
    State(app): State<Arc<App>>,
    Query(q): Query<HashMap<String, String>>,
) -> Json<Value> {
    let hours: i64 = q
        .get("hours")
        .and_then(|v| v.parse().ok())
        .unwrap_or(24)
        .clamp(1, 24 * 7);
    let ts = now_unix();
    let from = ts - hours * 3600;
    let bucket: i64 = if hours <= 1 {
        60
    } else if hours <= 6 {
        300
    } else if hours <= 24 {
        600
    } else {
        3600
    };
    let mut series = Vec::new();
    let mut daily = Vec::new();
    let settings = app.settings_snapshot();

    if let Ok(db) = app.db.lock() {
        let sql = format!(
            "SELECT (ts/{b})*{b} AS b, AVG(wall_w), AVG(cpu_temp), AVG(gpu_temp), AVG(cpu_pct), \
             AVG(net_rx_mbps), AVG(net_tx_mbps) \
             FROM samples WHERE ts >= ?1 GROUP BY b ORDER BY b",
            b = bucket
        );
        if let Ok(mut st) = db.prepare(&sql) {
            let rows = st.query_map(rusqlite::params![from], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Option<f64>>(1)?,
                    r.get::<_, Option<f64>>(2)?,
                    r.get::<_, Option<f64>>(3)?,
                    r.get::<_, Option<f64>>(4)?,
                    r.get::<_, Option<f64>>(5)?,
                    r.get::<_, Option<f64>>(6)?,
                ))
            });
            if let Ok(rows) = rows {
                for (b, w, ct, gt, cp, rx, tx) in rows.flatten() {
                    series.push(json!({
                        "ts": b,
                        "wall_w": w.map(round1),
                        "cpu_temp": ct.map(round1),
                        "gpu_temp": gt.map(round1),
                        "cpu_pct": cp.map(round1),
                        "net_rx_mbps": rx.map(round3),
                        "net_tx_mbps": tx.map(round3),
                    }));
                }
            }
        }
        if let Ok(mut st) =
            db.prepare("SELECT day, kwh FROM energy_daily WHERE day >= ?1 ORDER BY day")
        {
            let rows = st.query_map(rusqlite::params![vn_date(ts - 30 * 86400)], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
            });
            if let Ok(rows) = rows {
                for (day, kwh) in rows.flatten() {
                    daily.push(json!({
                        "day": day,
                        "kwh": round3(kwh),
                        "vnd": calc_vnd(&settings, kwh).round(),
                        "cost": round_money(&settings, calc_cost(&settings, kwh)),
                        "currency": settings.currency_code.clone(),
                        "pricing_mode": settings.pricing_mode.clone(),
                    }));
                }
            }
        }
    }

    Json(json!({
        "hours": hours,
        "bucket_sec": bucket,
        "series": series,
        "daily": daily,
    }))
}

pub async fn api_processes() -> (StatusCode, Json<Value>) {
    let mut procs: Vec<Value> = Vec::new();
    if let Some(o) = run(
        "ps",
        &["-eo", "pid,user,pcpu,rss,comm", "--sort=-pcpu", "--no-headers"],
    ) {
        for line in String::from_utf8_lossy(&o.stdout).lines() {
            let mut it = line.split_whitespace();
            let pid = it.next().and_then(|v| v.parse::<u32>().ok());
            let user = it.next().unwrap_or("").to_string();
            let cpu = it.next().and_then(|v| v.parse::<f64>().ok());
            let rss = it.next().and_then(|v| v.parse::<f64>().ok());
            let name = it.collect::<Vec<&str>>().join(" ");
            // Skip the `ps` we just spawned: its own %CPU is meaningless and it
            // would otherwise always sit on top of the table.
            if name.trim() == "ps" {
                continue;
            }
            if let (Some(pid), Some(cpu), Some(rss)) = (pid, cpu, rss) {
                procs.push(json!({
                    "pid": pid,
                    "name": name,
                    "cpu_pct": round1(cpu),
                    "mem_mb": round1(rss / 1024.0),
                    "user": user,
                }));
            }
            if procs.len() >= 15 {
                break;
            }
        }
    }
    (
        StatusCode::OK,
        Json(json!({ "ts": now_unix(), "count": procs.len(), "processes": procs })),
    )
}

/// `docker:<id|name>` log target from a `?service=` value.
///
/// Only the literal `docker:` prefix is matched case-insensitively; the id or
/// name behind it keeps its original case, because Docker names are case
/// sensitive (`MixedCaseName` must reach the daemon exactly as typed).
pub fn docker_log_target(requested: &str) -> Option<String> {
    if !requested
        .get(..7)
        .map(|p| p.eq_ignore_ascii_case("docker:"))
        .unwrap_or(false)
    {
        return None;
    }
    Some(requested[7..].trim().to_string())
}

/// `GET /api/logs?service=<unit>&lines=<1..200>` - read one unit's journal.
pub async fn api_logs(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Query(q): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    if let Err(err) = authorize(&app.cfg, &headers) {
        return denied(err);
    }
    let requested = q.get("service").map(|s| s.as_str()).unwrap_or("").trim().to_string();
    if requested.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "service is required", "allowed": app.cfg.loggable_units() })),
        );
    }
    let lines = q
        .get("lines")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(50)
        .clamp(1, MAX_LOG_LINES);
    // `docker:<id|name>` reads a container log through the Docker socket
    // (only the `docker:` prefix is matched case-insensitively: Docker names and
    // ids are case sensitive, so a `MixedCaseName` must reach the daemon intact)
    if let Some(id) = docker_log_target(&requested) {
        if !docker::valid_container_id(&id) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": format!("invalid container id: {id}") })),
            );
        }
        let sock = docker::socket_path();
        if !sock.exists() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({
                    "ok": false,
                    "error": format!("docker socket not found at {}", sock.display()),
                })),
            );
        }
        let live = app.live.read().map(|l| l.clone()).unwrap_or(Value::Null);
        let full = docker::resolve_id(&live, &id);
        return match docker::logs(&sock, &full, lines).await {
            Ok(log) => {
                let service = format!("docker:{id}");
                (
                    StatusCode::OK,
                    Json(json!({
                        "service": service,
                        "unit": service,
                        "container": full,
                        "lines": log,
                        "count": log.len(),
                        "requested_lines": lines,
                        "exit_code": 0,
                        "ts": now_unix(),
                    })),
                )
            }
            Err(e) => (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "ok": false, "error": e, "container": full })),
            ),
        };
    }
    let Some(unit) = log_unit(&app.cfg, &requested) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": format!("unknown service: {requested}"),
                "allowed": app.cfg.loggable_units(),
            })),
        );
    };
    let n = lines.to_string();
    let output = run(
        "journalctl",
        &["-u", &unit, "-n", &n, "--no-pager", "-o", "short-iso"],
    );
    let (text, exit) = match output {
        Some(o) => (combined(&o), o.status.code().unwrap_or(-1)),
        None => ("journalctl is not available".to_string(), -1),
    };
    let journal: Vec<String> = text
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.to_string())
        .collect();
    (
        StatusCode::OK,
        Json(json!({
            "service": unit,
            "unit": unit,
            "lines": journal,
            "count": journal.len(),
            "requested_lines": lines,
            "exit_code": exit,
            "ts": now_unix(),
        })),
    )
}

/// `GET /api/export.csv` - daily energy history as a spreadsheet download.
pub async fn api_export_csv(State(app): State<Arc<App>>) -> Response {
    let settings = app.settings_snapshot();
    let mut days: Vec<(String, f64)> = Vec::new();
    if let Ok(db) = app.db.lock() {
        if let Ok(mut st) = db.prepare("SELECT day, kwh FROM energy_daily ORDER BY day") {
            if let Ok(rows) = st.query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
            }) {
                for row in rows.flatten() {
                    days.push(row);
                }
            }
        }
    }
    let body = build_csv(&days, &settings);
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"g7-energy-history.csv\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        body,
    )
        .into_response()
}

/// Current tariff / adapter settings plus the derived cost estimate, so a
/// script (or `g7-stats --settings`) does not have to parse `/api/stats`.
pub async fn api_settings_get(State(app): State<Arc<App>>) -> Json<Value> {
    let s = app.settings_snapshot();
    Json(json!({
        "settings": s.to_json(),
        "rate_desc": s.rate_desc(),
        "energy": energy_report(&app),
    }))
}

pub async fn api_settings(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if let Err(err) = authorize(&app.cfg, &headers) {
        return denied(err);
    }
    // Reject a bad webhook URL loudly instead of silently ignoring it: the
    // masked placeholder and an empty string are the two legal non-URL inputs.
    if let Some(raw) = body.get("webhook_url").and_then(|v| v.as_str()) {
        if !raw.is_empty() && !raw.contains('•') {
            if let Err(e) = notify::validate_webhook_url(raw) {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("invalid webhook_url: {e}") })),
                );
            }
        }
    }
    let mut s = app.settings_snapshot();
    let changed = s.apply_patch(&body);
    if !changed.is_empty() {
        if let Ok(db) = app.db.lock() {
            if let Err(e) = s.save(&db) {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                );
            }
        }
    }
    if let Ok(mut w) = app.settings.write() {
        *w = s.clone();
    }
    // recompute costs instantly with the new settings
    let energy = energy_report(&app);
    (
        StatusCode::OK,
        Json(json!({
            "ok": true,
            "applied": changed.len(),
            "changed": changed,
            "settings": s.to_json(),
            "energy": energy,
        })),
    )
}

pub async fn api_action(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> (StatusCode, Json<Value>) {
    if let Err(err) = authorize(&app.cfg, &headers) {
        return denied(err);
    }
    let action = body.get("action").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();
    let target = body.get("target").and_then(|v| v.as_str()).unwrap_or("").trim().to_string();

    let planned = match validate_action(&app.cfg, &action, &target) {
        Ok(p) => p,
        Err((code, msg)) => return (code, Json(json!({ "ok": false, "error": msg }))),
    };

    match planned {
        PlannedAction::Service { verb, unit } => {
            let out = run("systemctl", &[verb.as_str(), unit.as_str()]);
            let detail = match out {
                Some(o) => combined(&o),
                None => "systemctl could not be executed".to_string(),
            };
            let services = crate::sysfs::collect_services(&app.cfg);
            app.live_set("services", services.clone());
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "action": action,
                    "target": unit,
                    "message": format!("systemctl {verb} {unit}"),
                    "detail": detail,
                    "services": services,
                })),
            )
        }
        PlannedAction::Spindown => {
            let dev = app.devices.hdd.clone();
            let _ = run("sync", &[]);
            let out = run("/usr/sbin/hdparm", &["-y", dev.as_str()])
                .or_else(|| run("hdparm", &["-y", dev.as_str()]));
            match out {
                Some(o) if o.status.success() => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "action": action,
                        "target": dev,
                        "message": "HDD parked (hdparm -y)",
                        "detail": combined(&o),
                    })),
                ),
                Some(o) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": false,
                        "action": action,
                        "target": dev,
                        "error": format!("hdparm -y failed (exit {:?})", o.status.code()),
                        "detail": combined(&o),
                    })),
                ),
                None => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": "hdparm is not installed" })),
                ),
            }
        }
        PlannedAction::Smart => {
            // Never wake a sleeping HDD unless the caller explicitly says so.
            let standby_safe = smart_probe_standby_safe(&body);
            let mut detail = Vec::new();
            let mut hdd_state = String::new();
            let mut message = if standby_safe {
                "SMART re-read (non-waking, -n standby)".to_string()
            } else {
                "SMART re-read (forced wake)".to_string()
            };
            if let Some(s) = crate::sysfs::smartctl(Path::new(&app.devices.hdd), standby_safe) {
                hdd_state = s.get("state").and_then(|v| v.as_str()).unwrap_or("active").to_string();
                if hdd_state == "STANDBY" {
                    // cached SMART (memory + database) stays untouched
                    detail.push("hdd: STANDBY (probe skipped, cached SMART retained)".to_string());
                    message = SMART_STANDBY_MSG.to_string();
                } else {
                    cache_smart(&app, &s);
                    detail.push(format!(
                        "hdd: {}",
                        s.get("health").and_then(|v| v.as_str()).unwrap_or("unknown")
                    ));
                }
            }
            if let Some(s) = crate::sysfs::smartctl(Path::new(&app.devices.ssd), standby_safe) {
                detail.push(format!(
                    "ssd: {}",
                    s.get("health").and_then(|v| v.as_str()).unwrap_or("unknown")
                ));
            }
            let disks = disks_snapshot(&app);
            app.live_set("disks", disks.clone());
            (
                StatusCode::OK,
                Json(json!({
                    "ok": true,
                    "action": action,
                    "message": message,
                    "force": !standby_safe,
                    "hdd_state": hdd_state,
                    "detail": detail.join(", "),
                    "disks": disks,
                })),
            )
        }
        PlannedAction::Power { verb } => {
            // Delay the transition so the HTTP response reaches the browser first.
            let cmd = format!("sleep 1 && systemctl {verb}");
            match std::process::Command::new("/bin/sh").arg("-c").arg(&cmd).spawn() {
                Ok(_) => (
                    StatusCode::OK,
                    Json(json!({ "ok": true, "action": action, "message": format!("{verb} in 1s") })),
                ),
                Err(e) => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                ),
            }
        }
        PlannedAction::ProcessKill(pid) => {
            // SIGTERM only: nothing here can send SIGKILL or a signal number.
            let pid_s = pid.to_string();
            let out = run("kill", &["-TERM", pid_s.as_str()])
                .or_else(|| run("/bin/kill", &["-TERM", pid_s.as_str()]));
            match out {
                Some(o) if o.status.success() => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "action": action,
                        "target": pid_s,
                        "signal": "SIGTERM",
                        "message": format!("SIGTERM sent to PID {pid}"),
                        "detail": combined(&o),
                    })),
                ),
                Some(o) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": false,
                        "action": action,
                        "target": pid_s,
                        "signal": "SIGTERM",
                        "error": format!("kill failed (exit {:?})", o.status.code()),
                        "detail": combined(&o),
                    })),
                ),
                None => (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": "kill could not be executed" })),
                ),
            }
        }
        PlannedAction::Docker { verb, id } => {
            let sock = docker::socket_path();
            if !sock.exists() {
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(json!({
                        "ok": false,
                        "action": action,
                        "error": format!("docker socket not found at {}", sock.display()),
                    })),
                );
            }
            let live = app.live.read().map(|l| l.clone()).unwrap_or(Value::Null);
            let full = docker::resolve_id(&live, &id);
            // self-stop guard, applied AFTER the name/short-id resolution so
            // `docker_stop` on `g7-monitor`, its short id or its full id is
            // always refused instead of killing the monitor
            if docker::is_own_container(&live, &full) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "ok": false,
                        "action": action,
                        "target": full,
                        "error": "refusing to act on the container running g7-monitor",
                    })),
                );
            }
            match docker::action(&sock, verb, &full).await {
                Ok(message) => (
                    StatusCode::OK,
                    Json(json!({
                        "ok": true,
                        "action": action,
                        "target": full,
                        "message": message,
                    })),
                ),
                Err(e) => (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "action": action, "target": full, "error": e })),
                ),
            }
        }
    }
}

/// `POST /api/alerts/test` - push one test notification through the configured
/// webhook so the operator can verify the setup without waiting for an alert.
pub async fn api_alerts_test(
    State(app): State<Arc<App>>,
    headers: HeaderMap,
) -> (StatusCode, Json<Value>) {
    if let Err(err) = authorize(&app.cfg, &headers) {
        return denied(err);
    }
    let settings = app.settings_snapshot();
    if !settings.webhook_configured() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "ok": false,
                "error": "no webhook configured: set webhook_url in /api/settings first",
                "webhook_configured": false,
            })),
        );
    }
    let ts = now_unix();
    let delivery = notify::deliver(
        settings.clone(),
        "g7-monitor test notification".to_string(),
        format!(
            "test push from {} ({})",
            app.cfg.host(),
            env!("CARGO_PKG_VERSION")
        ),
    )
    .await;
    if let Ok(mut n) = app.notifier.lock() {
        n.record(ts, &delivery);
    }
    let code = if delivery.ok {
        StatusCode::OK
    } else {
        StatusCode::BAD_GATEWAY
    };
    (
        code,
        Json(json!({
            "ok": delivery.ok,
            "webhook_configured": true,
            "webhook_type": settings.webhook_type,
            "message": delivery.message,
            "ts": ts,
            "last_notification": delivery.to_json(ts),
        })),
    )
}

/// Persist freshly read HDD SMART data so the badge survives a restart.
pub fn cache_smart(app: &Arc<App>, smart: &Value) {
    if let Ok(mut c) = app.smart_cache.lock() {
        c.insert("hdd".to_string(), smart.clone());
    }
    if let Ok(db) = app.db.lock() {
        let _ = save_setting(&db, "smart_cache_hdd", smart.to_string());
    }
}

pub fn disks_snapshot(app: &Arc<App>) -> Value {
    let cache = app.smart_cache.lock().map(|c| c.clone()).unwrap_or_default();
    let disks = crate::sysfs::collect_disks(&app.cfg, &app.devices, &cache);
    // remember a fresh HDD reading
    if let Some(hdd) = disks
        .as_array()
        .and_then(|a| a.iter().find(|d| d.get("key").and_then(|k| k.as_str()) == Some("hdd")))
    {
        if let Some(smart) = hdd.get("smart") {
            if smart.get("stale").and_then(|v| v.as_bool()) == Some(false) {
                cache_smart(app, smart);
            }
        }
    }
    disks
}

/// Path helper for the static handler tests.
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Raw;

    fn cfg() -> Config {
        Config::from_raw(&Raw::default())
    }

    #[test]
    fn action_allows_managed_units_only() {
        let c = cfg();
        assert_eq!(
            validate_action(&c, "service_restart", "hd-idle"),
            Ok(PlannedAction::Service { verb: "restart".into(), unit: "hd-idle".into() })
        );
        assert_eq!(
            validate_action(&c, "service_stop", "SMBd"),
            Ok(PlannedAction::Service { verb: "stop".into(), unit: "smbd".into() })
        );
        assert_eq!(
            validate_action(&c, "service_start", "gnome-remote-desktop"),
            Ok(PlannedAction::Service {
                verb: "start".into(),
                unit: "gnome-remote-desktop.service".into()
            })
        );
    }

    #[test]
    fn action_forbids_protected_units_with_403() {
        let c = cfg();
        for unit in [
            "ssh",
            "ssh.socket",
            "sshd.service",
            "tailscaled",
            "tailscaled.service",
            "g7-monitor",
            "g7-monitor.service",
        ] {
            let r = validate_action(&c, "service_stop", unit);
            assert!(
                matches!(r, Err((StatusCode::FORBIDDEN, _))),
                "{unit} must be forbidden, got {r:?}"
            );
        }
    }

    #[test]
    fn action_rejects_unknown_targets_with_400() {
        let c = cfg();
        assert!(matches!(
            validate_action(&c, "service_stop", "firewalld"),
            Err((StatusCode::BAD_REQUEST, _))
        ));
        assert!(matches!(validate_action(&c, "rm -rf /", ""), Err((StatusCode::BAD_REQUEST, _))));
        assert!(matches!(
            validate_action(&c, "service_stop", ""),
            Err((StatusCode::BAD_REQUEST, _))
        ));
        assert!(matches!(
            validate_action(&c, "service_stop", "smbd; reboot"),
            Err((StatusCode::BAD_REQUEST, _))
        ));
    }

    #[test]
    fn action_accepts_safe_security_actions() {
        let c = cfg();
        assert_eq!(validate_action(&c, "hdd_spindown", ""), Ok(PlannedAction::Spindown));
        assert_eq!(validate_action(&c, "refresh_smart", ""), Ok(PlannedAction::Smart));
        assert_eq!(validate_action(&c, "reboot", ""), Ok(PlannedAction::Power { verb: "reboot" }));
        assert_eq!(
            validate_action(&c, "poweroff", ""),
            Ok(PlannedAction::Power { verb: "poweroff" })
        );
    }

    #[test]
    fn log_allowlist_covers_managed_and_monitored() {
        let c = cfg();
        assert_eq!(log_unit(&c, "smbd").as_deref(), Some("smbd"));
        assert_eq!(log_unit(&c, "SMBd").as_deref(), Some("smbd"));
        assert_eq!(log_unit(&c, "ssh.socket").as_deref(), Some("ssh.socket"));
        assert_eq!(log_unit(&c, "g7-monitor").as_deref(), Some("g7-monitor"));
        assert_eq!(
            log_unit(&c, "gnome-remote-desktop").as_deref(),
            Some("gnome-remote-desktop.service")
        );
        assert_eq!(log_unit(&c, "firewalld"), None);
        assert_eq!(log_unit(&c, "../etc/passwd"), None);
        assert_eq!(log_unit(&c, ""), None);
        // sockets are never aliased to services
        assert_eq!(log_unit(&c, "cockpit"), None);
    }

    #[test]
    fn csv_export_has_header_and_rows() {
        let mut s = Settings::default();
        s.pricing_mode = "fixed".into();
        s.fixed_rate_vnd = 3000.0;
        let csv = build_csv(
            &[("2026-12-25".to_string(), 0.25), ("2026-12-26".to_string(), 1.0)],
            &s,
        );
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "date,kwh,cost,currency,pricing_mode");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[1], "2026-12-25,0.250000,750,VND,fixed");
        assert_eq!(lines[2], "2026-12-26,1.000000,3000,VND,fixed");
    }

    #[test]
    fn csv_export_quotes_and_uses_current_pricing_mode() {
        let s = Settings::default();
        let csv = build_csv(&[("2026-12-26".to_string(), 0.5)], &s);
        assert!(csv.contains(",evn\n"), "tier pricing mode is reported: {csv}");
        // EVN tier 5 (3350) + 8% VAT on 0.5 kWh
        assert!(csv.contains(",1809,"), "{csv}");
        assert_eq!(csv_field("a,b"), "\"a,b\"");
        assert_eq!(csv_field("plain"), "plain");
        assert_eq!(csv_field("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn csv_export_is_header_only_without_data() {
        let csv = build_csv(&[], &Settings::default());
        assert_eq!(csv, CSV_HEADER);
        assert_eq!(csv, "date,kwh,cost,currency,pricing_mode\n");
    }

    #[test]
    fn address_prefers_tailscale_then_lan() {
        assert_eq!(pick_addr(Some("10.0.0.5"), Some("192.168.1.8")).as_deref(), Some("10.0.0.5"));
        assert_eq!(pick_addr(None, Some("192.168.1.8")).as_deref(), Some("192.168.1.8"));
        assert_eq!(pick_addr(Some("  "), None), None);
        assert_eq!(pick_addr(None, None), None);
    }

    #[test]
    fn mime_types_are_explicit() {
        assert_eq!(mime_for(Path::new("a/index.html")), "text/html; charset=utf-8");
        assert_eq!(mime_for(Path::new("assets/x.js")), "application/javascript; charset=utf-8");
        assert_eq!(mime_for(Path::new("assets/x.css")), "text/css; charset=utf-8");
        assert_eq!(mime_for(Path::new("a.csv")), "text/csv; charset=utf-8");
        assert_eq!(mime_for(Path::new("a.woff2")), "font/woff2");
    }

    #[test]
    fn static_handler_serves_index_and_blocks_traversal() {
        let dir = std::env::temp_dir().join(format!("g7mon-web-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.html"), "<html>ok</html>").unwrap();
        std::fs::write(dir.join("assets/app.js"), "console.log(1)").unwrap();

        let ok = static_file_response(&dir, "/");
        assert_eq!(ok.status(), StatusCode::OK);
        let asset = static_file_response(&dir, "/assets/app.js");
        assert_eq!(asset.status(), StatusCode::OK);
        let deep_link = static_file_response(&dir, "/hardware");
        assert_eq!(deep_link.status(), StatusCode::OK, "SPA deep links fall back to index.html");
        let blocked = static_file_response(&dir, "/../etc/passwd");
        assert_eq!(blocked.status(), StatusCode::NOT_FOUND);
        let missing_asset = static_file_response(&dir, "/assets/missing.js");
        assert_eq!(missing_asset.status(), StatusCode::NOT_FOUND, "missing hashed asset must not fall back to HTML");
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ------------------------------------------------------ security guard

    fn token_cfg(token: Option<&str>) -> Config {
        let raw = match token {
            Some(t) => Raw::from_parts("", &[("G7_API_TOKEN", t)]),
            None => Raw::default(),
        };
        Config::from_raw(&raw)
    }

    fn hdrs(pairs: &[(header::HeaderName, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(k.clone(), v.parse().unwrap());
        }
        h
    }

    fn status(result: Result<(), (StatusCode, String)>) -> Option<StatusCode> {
        result.err().map(|(c, _)| c)
    }

    #[test]
    fn api_token_is_required_when_configured() {
        let open = token_cfg(None);
        assert_eq!(status(authorize(&open, &HeaderMap::new())), None, "no token configured: open");
        assert_eq!(status(authorize(&open, &hdrs(&[(header::AUTHORIZATION, "Bearer nope")]))), None);

        let cfg = token_cfg(Some("s3cret"));
        // 401 without a token
        assert_eq!(status(authorize(&cfg, &HeaderMap::new())), Some(StatusCode::UNAUTHORIZED));
        // 401 with the wrong token
        assert_eq!(
            status(authorize(&cfg, &hdrs(&[(header::AUTHORIZATION, "Bearer wrong")]))),
            Some(StatusCode::UNAUTHORIZED)
        );
        assert_eq!(status(authorize(&cfg, &hdrs(&[(header::HeaderName::from_static("x-api-token"), "wrong")]))), Some(StatusCode::UNAUTHORIZED));
        // 200 with either accepted header
        assert_eq!(status(authorize(&cfg, &hdrs(&[(header::AUTHORIZATION, "Bearer s3cret")]))), None);
        assert_eq!(status(authorize(&cfg, &hdrs(&[(header::AUTHORIZATION, "bearer s3cret")]))), None);
        assert_eq!(status(authorize(&cfg, &hdrs(&[(header::HeaderName::from_static("x-api-token"), "s3cret")]))), None);
        // a blank token keeps the API open (feature disabled, not "empty password")
        let blank = token_cfg(Some("   "));
        assert_eq!(status(authorize(&blank, &HeaderMap::new())), None);
    }

    #[test]
    fn cross_origin_posts_are_forbidden_same_origin_and_cli_pass() {
        let cfg = token_cfg(None);
        // CLI / curl: no Origin header at all
        assert_eq!(status(authorize(&cfg, &hdrs(&[(header::HOST, "192.168.1.9:8080")]))), None);
        // same-origin browser request
        assert_eq!(
            status(authorize(
                &cfg,
                &hdrs(&[
                    (header::HOST, "g7-nas.tailnet.ts.net:8080"),
                    (header::ORIGIN, "http://g7-nas.tailnet.ts.net:8080"),
                ])
            )),
            None
        );
        // loopback origins are trusted even behind a proxy that rewrites Host
        assert_eq!(
            status(authorize(
                &cfg,
                &hdrs(&[
                    (header::HOST, "127.0.0.1:8080"),
                    (header::ORIGIN, "http://localhost:5173"),
                ])
            )),
            None
        );
        // a foreign site trying to drive the API
        assert_eq!(
            status(authorize(
                &cfg,
                &hdrs(&[
                    (header::HOST, "192.168.1.9:8080"),
                    (header::ORIGIN, "https://evil.example"),
                ])
            )),
            Some(StatusCode::FORBIDDEN)
        );
        // opaque origin (sandboxed frame / file://)
        assert_eq!(
            status(authorize(&cfg, &hdrs(&[(header::HOST, "192.168.1.9:8080"), (header::ORIGIN, "null")]))),
            Some(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn host_parsing_handles_ports_and_ipv6() {
        assert_eq!(host_of("http://box:8080").as_deref(), Some("box"));
        assert_eq!(host_of("box:8080").as_deref(), Some("box"));
        assert_eq!(host_of("https://Box.LAN./x").as_deref(), Some("box.lan"));
        assert_eq!(host_of("http://[::1]:8080").as_deref(), Some("[::1]"));
        assert_eq!(host_of("http://user:pw@box:1/").as_deref(), Some("box"));
        assert_eq!(host_of(""), None);
    }

    // ------------------------------------------------------------ SMART

    #[test]
    fn refresh_smart_never_forces_a_wake_by_default() {
        // default body (Web button, TUI, plain CLI) must be non-waking
        assert!(smart_probe_standby_safe(&json!({})));
        assert!(smart_probe_standby_safe(&json!({ "action": "refresh_smart" })));
        assert!(!smart_force(&json!({ "action": "refresh_smart" })));
        // explicit opt-out stays non-waking
        assert!(smart_probe_standby_safe(&json!({ "force": false })));
        // only a real boolean true wakes the drive
        assert!(!smart_probe_standby_safe(&json!({ "force": true })));
        assert!(smart_force(&json!({ "force": true })));
        // strings, nulls and junk never count as consent
        for junk in [json!("true"), json!(1), json!(null), json!([true])] {
            assert!(!smart_force(&json!({ "force": junk })), "{junk} must not force a wake");
        }
        assert!(SMART_STANDBY_MSG.contains("STANDBY"));
        assert!(SMART_STANDBY_MSG.contains("cached SMART retained"));
    }

    // ---------------------------------------------------- stats metadata

    #[test]
    fn stats_metadata_exposes_retention_and_allowlists() {
        assert_eq!(KEEP_SECS / 86_400, 7);
        assert_eq!(SAMPLE_SECS, 30);
        let cfg = cfg();
        // the two lists the Web/TUI must not duplicate
        assert!(cfg.manageable_unit("smbd").is_some());
        assert!(cfg.is_protected("tailscaled"));
    }

    // ------------------------------------------------- process_kill guard

    #[test]
    fn webhook_url_validation_is_strict() {
        use crate::notify::validate_webhook_url;
        assert!(validate_webhook_url("https://discord.com/api/webhooks/1/tok").is_ok());
        // a LAN ntfy still works
        assert!(validate_webhook_url("http://192.168.1.9:9999/hook").is_ok());
        assert!(validate_webhook_url("file:///etc/passwd").is_err());
        assert!(validate_webhook_url("ftp://host/x").is_err());
        assert!(validate_webhook_url("http://169.254.169.254/latest").is_err());
        // loopback is refused, plain and mapped, v4 and v6
        assert!(validate_webhook_url("http://127.0.0.1:9999/hook").is_err());
        assert!(validate_webhook_url("http://localhost:8080/hook").is_err());
        assert!(validate_webhook_url("http://[::1]:8080/hook").is_err());
        assert!(validate_webhook_url("http://[::ffff:169.254.169.254]:80/x").is_err());
        assert!(validate_webhook_url("not a url").is_err());
        assert!(validate_webhook_url("https://h/\u{7}x").is_err());
    }

    #[test]
    fn protected_process_names_cover_the_docker_and_ssh_stack() {
        // losing any of these cuts remote access or the container runtime
        for comm in ["sshd-session", "dockerd", "containerd", "sshd", "tailscaled"] {
            assert!(protected_comm(comm), "{comm} must be protected");
        }
        assert!(!protected_comm("bash"));
        // the guard refuses PID 0 with 403, exactly like PID 1
        assert!(matches!(
            guard_process_kill("0", 4242, "/sbin/init", "systemd"),
            Err((StatusCode::FORBIDDEN, _))
        ));
    }

    #[test]
    fn process_kill_denies_pid_one_self_and_kernel_threads() {
        let own = 4242;
        // PID 0 and 1 are always refused
        for pid in ["0", "1", " 1 "] {
            assert!(
                matches!(
                    guard_process_kill(pid, own, "/sbin/init", "systemd"),
                    Err((StatusCode::FORBIDDEN, _))
                ),
                "{pid} must be forbidden"
            );
        }
        // the monitor never signals itself
        assert!(matches!(
            guard_process_kill("4242", own, "/usr/local/bin/g7-monitor", "g7-monitor"),
            Err((StatusCode::FORBIDDEN, _))
        ));
        // kernel threads have no cmdline
        assert!(matches!(
            guard_process_kill("17", own, "", "kworker/0:1"),
            Err((StatusCode::FORBIDDEN, _))
        ));
        assert!(matches!(
            guard_process_kill("17", own, "   ", "ksoftirqd/0"),
            Err((StatusCode::FORBIDDEN, _))
        ));
    }

    #[test]
    fn process_kill_denies_protected_service_names() {
        for comm in [
            "systemd",
            "systemd-logind",
            "systemd-journal",
            "init",
            "sshd",
            "tailscaled",
            "g7-monitor",
            "dbus-daemon",
            "smbd",
            "nmbd",
            "hd-idle",
            "cockpit-bridge",
            "gnome-remote-de",
            "Xorg",
            "gnome-shell",
        ] {
            assert!(
                matches!(
                    guard_process_kill("1234", 1, "/usr/bin/whatever", comm),
                    Err((StatusCode::FORBIDDEN, _))
                ),
                "{comm} must be protected"
            );
            assert!(protected_comm(comm), "{comm} must be in the protected list");
        }
        // ordinary user processes are allowed
        assert!(!protected_comm("node"));
        assert!(!protected_comm("ffmpeg"));
        assert!(!protected_comm(""));
        assert_eq!(guard_process_kill("1234", 1, "ffmpeg -i in.mp4", "ffmpeg"), Ok(1234));
        assert_eq!(
            guard_process_kill(" 1234 ", 1, "/usr/bin/node server.js", "node"),
            Ok(1234)
        );
    }

    #[test]
    fn process_kill_rejects_non_numeric_targets_with_400() {
        for target in ["", " ", "abc", "-1", "1.5", "1;reboot", "0x10", "99999999999", "../1"] {
            assert!(
                matches!(parse_pid(target), Err((StatusCode::BAD_REQUEST, _))),
                "{target} must be a 400"
            );
            assert!(matches!(
                guard_process_kill(target, 2, "x", "node"),
                Err((StatusCode::BAD_REQUEST, _))
            ));
        }
        assert_eq!(parse_pid("1234"), Ok(1234));
        // a PID that does not exist is a 400, never a signal
        assert!(matches!(
            validate_process_kill("999999"),
            Err((StatusCode::BAD_REQUEST, _))
        ));
        // PID 1 exists but stays forbidden
        assert!(matches!(
            validate_process_kill("1"),
            Err((StatusCode::FORBIDDEN, _))
        ));
    }

    #[test]
    fn process_kill_is_routed_through_validate_action() {
        let c = cfg();
        assert!(matches!(
            validate_action(&c, "process_kill", "1"),
            Err((StatusCode::FORBIDDEN, _))
        ));
        assert!(matches!(
            validate_action(&c, "process_kill", "nope"),
            Err((StatusCode::BAD_REQUEST, _))
        ));
    }

    // ---------------------------------------------------- docker actions

    #[test]
    fn docker_actions_are_validated() {
        let c = cfg();
        assert_eq!(
            validate_action(&c, "docker_start", "g7-web"),
            Ok(PlannedAction::Docker { verb: "start", id: "g7-web".into() })
        );
        assert_eq!(
            validate_action(&c, "docker_stop", "3f4a1b2c9d8e"),
            Ok(PlannedAction::Docker { verb: "stop", id: "3f4a1b2c9d8e".into() })
        );
        assert_eq!(
            validate_action(&c, "docker_restart", "g7-web"),
            Ok(PlannedAction::Docker { verb: "restart", id: "g7-web".into() })
        );
        for bad in ["", " ", "../etc/passwd", "web/../x", "-x", "web stop"] {
            assert!(
                matches!(
                    validate_action(&c, "docker_stop", bad),
                    Err((StatusCode::BAD_REQUEST, _))
                ),
                "{bad} must be rejected"
            );
        }
    }

    #[test]
    fn docker_logs_requests_are_validated() {
        // the id half of `docker:<id>` goes through the same allowlist
        assert!(crate::docker::valid_container_id("g7-web"));
        assert!(!crate::docker::valid_container_id("docker:g7-web"));
        assert!(!crate::docker::valid_container_id("g7-web?tail=1"));
    }

    #[test]
    fn docker_log_targets_keep_the_container_name_case() {
        // only the `docker:` prefix is case insensitive
        assert_eq!(docker_log_target("docker:g7-web").as_deref(), Some("g7-web"));
        assert_eq!(
            docker_log_target("DOCKER:MixedCaseName").as_deref(),
            Some("MixedCaseName")
        );
        assert_eq!(
            docker_log_target("docker:3F4A1B2C9D8E").as_deref(),
            Some("3F4A1B2C9D8E")
        );
        // a journal unit is never mistaken for a container
        assert_eq!(docker_log_target("smbd"), None);
        assert_eq!(docker_log_target("docke:g7-web"), None);
        assert_eq!(docker_log_target(""), None);
    }

    // ---------------------------------------------------- stats thresholds

    fn stats_app(cpu_temp: f64, disk_pct: f64) -> Arc<App> {
        let live = json!({
            "temps": { "cpu": cpu_temp },
            "disks": [
                { "key": "ssd", "pct": disk_pct },
                { "key": "hdd", "pct": disk_pct }
            ],
            "services": []
        });
        Arc::new(App {
            cfg: Arc::new(cfg()),
            devices: crate::detect::Devices {
                hdd: "sda".into(),
                ssd: "nvme0n1".into(),
            },
            db: std::sync::Mutex::new(
                rusqlite::Connection::open_in_memory().expect("in-memory db"),
            ),
            settings: std::sync::RwLock::new(Settings::default()),
            live: std::sync::RwLock::new(live),
            pending_kwh: std::sync::Mutex::new(0.0),
            smart_cache: std::sync::Mutex::new(std::collections::HashMap::new()),
            notifier: std::sync::Mutex::new(crate::notify::Notifier::default()),
        })
    }

    fn alert_ids(v: &Value) -> Vec<String> {
        v["alerts"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|x| x["id"].as_str().map(|s| s.to_string()))
                    .collect()
            })
            .unwrap_or_default()
    }

    #[tokio::test]
    async fn stats_alerts_follow_the_configured_thresholds() {
        // 70 °C is under the 80 °C default, 90 % SSD/HDD is over the 85 % default
        let app = stats_app(70.0, 90.0);
        let Json(first) = api_stats(State(app.clone())).await;
        assert!(!alert_ids(&first).contains(&"cpu_temp".to_string()));
        assert!(alert_ids(&first).contains(&"ssd_usage".to_string()));
        assert!(alert_ids(&first).contains(&"hdd_usage".to_string()));

        // a stricter CPU limit and a looser disk limit change /api/stats at once
        {
            let mut s = app.settings.write().expect("settings lock");
            s.alert_cpu_temp_c = 60.0;
            s.alert_disk_pct = 95.0;
        }
        let Json(second) = api_stats(State(app.clone())).await;
        let ids = alert_ids(&second);
        assert!(ids.contains(&"cpu_temp".to_string()));
        assert!(!ids.contains(&"ssd_usage".to_string()));
        assert!(!ids.contains(&"hdd_usage".to_string()));
        assert!(second["alerts_summary"]["total"].as_u64().unwrap() >= 1);

        // and raising the CPU limit above the reading clears that alert too
        {
            let mut s = app.settings.write().expect("settings lock");
            s.alert_cpu_temp_c = 95.0;
        }
        let Json(third) = api_stats(State(app)).await;
        assert!(!alert_ids(&third).contains(&"cpu_temp".to_string()));
    }

    // -------------------------------------------------- csv / currency

    #[test]
    fn csv_follows_the_configured_currency() {
        let mut s = Settings::default();
        s.apply_patch(&json!({ "preset": "us_avg" }));
        let csv = build_csv(&[("2026-12-26".to_string(), 10.0)], &s);
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(lines[0], "date,kwh,cost,currency,pricing_mode");
        // 10 kWh * 0.17 USD, two decimals, no symbol
        assert_eq!(lines[1], "2026-12-26,10.000000,1.70,USD,fixed");
    }

    #[test]
    fn energy_report_has_currency_aware_costs() {
        // pure helpers behind the report: same numbers, currency aware keys
        let mut s = Settings::default();
        s.pricing_mode = "fixed".into();
        s.fixed_rate_vnd = 3500.0;
        assert_eq!(calc_cost(&s, 2.0), calc_vnd(&s, 2.0));
        assert_eq!(round_money(&s, 7000.4), 7000.0);
        assert_eq!(format_money(&s, 7000.0), "7000 VND");
        s.apply_patch(&json!({ "preset": "eu_avg" }));
        assert_eq!(format_money(&s, calc_cost(&s, 2.0)), "\u{20ac}0.60");
    }
}
